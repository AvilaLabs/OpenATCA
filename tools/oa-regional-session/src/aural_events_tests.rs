//! The aural events of a frame, made from its alerts and tracks (row w2-69, OA-CA-083, OA-CA-084).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

const NOW: i64 = 1_800_000_000_000_000_000;
const S: i64 = 1_000_000_000;

fn alert(net: u8, key_a: u32, key_b: u32, start_ns: i64, grade: u8) -> dif::AlertRecord {
    dif::AlertRecord {
        net,
        key_a,
        key_b,
        start_ns,
        grade,
        ack: dif::ACK_UNACKNOWLEDGED,
        flags: dif::FLAG_REQUIRED,
        ..dif::AlertRecord::default()
    }
}

/// A track at `lat_e7` and `lon_e7` flying `east_mmps` and `north_mmps`, level at 20,000 ft.
fn track(key: u32, lat_e7: i32, lon_e7: i32, east_mmps: i32, north_mmps: i32) -> dif::TrackRecord {
    dif::TrackRecord {
        key,
        lat_e7,
        lon_e7,
        altitude_ft: 20_000,
        altitude_kind: dif::ALT_REPORTED,
        east_mmps,
        north_mmps,
        vertical_rate_fpm: 0,
        ..dif::TrackRecord::default()
    }
}

/// Two aircraft 0.1 degree of latitude apart (11 km), the first at the south. `north_mmps` is the
/// first one's northward speed and `other_north_mmps` the second's: the pair closes when the
/// first goes north and the second south.
fn pair(a: u32, b: u32, north_mmps: i32, other_north_mmps: i32) -> [dif::TrackRecord; 2] {
    [
        track(a, 400_000_000, -870_000_000, 0, north_mmps),
        track(b, 401_000_000, -870_000_000, 0, other_north_mmps),
    ]
}

fn update(
    book: &mut AuralBook,
    at: i64,
    alerts: &[dif::AlertRecord],
    tracks: &[dif::TrackRecord],
) -> Vec<dif::AuralEvent> {
    let mut out = Vec::new();
    book.update((at, 0), alerts, tracks, &mut out);
    out
}

fn phases(events: &[dif::AuralEvent]) -> Vec<(u8, u8)> {
    events.iter().map(|e| (e.phase, e.stop_reason)).collect()
}

// Derivation: an alert that opens sounds at once and its event starts at the frame's time; the next
// frames continue it with that start; a grade that is higher than the sounding one's is a rise
// and a grade equal to it is not; the event names the alert by its own identity and grade.
// REQ: OA-CA-083
#[test]
fn a_sound_starts_with_its_alert_continues_and_is_raised_by_a_higher_grade() {
    let mut book = AuralBook::new();
    let tracks = pair(1, 2, 100_000, -100_000);
    let mut ca = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW - 5 * S, 1);
    let first = update(&mut book, NOW, &[ca], &tracks);
    assert_eq!(phases(&first), [(dif::AURAL_START, 0)]);
    let e = first[0];
    assert_eq!(e.kind, dif::AURAL_CONFLICT_ALERT);
    assert_eq!(
        (e.net, e.key_a, e.key_b, e.key_c, e.alert_start_ns, e.grade),
        (dif::NET_CONFLICT_ALERT, 1, 2, 0, NOW - 5 * S, 1)
    );
    assert_eq!(e.start_ns, NOW);
    let second = update(&mut book, NOW + S, &[ca], &tracks);
    assert_eq!(phases(&second), [(dif::AURAL_CONTINUING, 0)]);
    assert_eq!(
        second[0].start_ns, NOW,
        "the start is the first frame it sounded in"
    );
    ca.grade = 3;
    let third = update(&mut book, NOW + 2 * S, &[ca], &tracks);
    assert_eq!(phases(&third), [(dif::AURAL_RAISED, 0)]);
    assert_eq!((third[0].grade, third[0].start_ns), (3, NOW));
    // The same grade again is a continuing sound; the rise was said once.
    let fourth = update(&mut book, NOW + 3 * S, &[ca], &tracks);
    assert_eq!(phases(&fourth), [(dif::AURAL_CONTINUING, 0)]);
    assert_eq!(book.sounding(), 1);
}

// Derivation: the controller's act shows in the alert's ack (a pair suppression is 2, the terrain
// inhibit of the aircraft 1). The first frame in which the alert is acknowledged states one stop,
// acknowledged; the next states nothing, though the alert is still listed. An alert that closes
// states one stop, alert closed, and nothing after it.
// REQ: OA-CA-083
#[test]
fn an_acknowledgement_stops_the_sound_once_and_so_does_the_close_of_the_alert() {
    let mut book = AuralBook::new();
    let tracks = pair(1, 2, 100_000, -100_000);
    let a = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 2);
    let b = alert(dif::NET_CONFLICT_ALERT, 1, 3, NOW, 2);
    let terrain = alert(dif::NET_TERRAIN, 9, 0, NOW, 3);
    let all = [a, b, terrain];
    let started = update(&mut book, NOW, &all, &tracks);
    assert_eq!(started.len(), 3);
    // The pair (1,2) is suppressed, the terrain alert's aircraft inhibited, the pair (1,3) closed.
    let suppressed = dif::AlertRecord {
        ack: dif::ACK_SUPPRESSED,
        ..a
    };
    let inhibited = dif::AlertRecord {
        ack: dif::ACK_ACKNOWLEDGED,
        ..terrain
    };
    let stopped = update(&mut book, NOW + S, &[suppressed, inhibited], &tracks);
    let mut reasons: Vec<(u8, u8)> = stopped.iter().map(|e| (e.net, e.stop_reason)).collect();
    reasons.sort_unstable();
    assert_eq!(
        reasons,
        [
            (dif::NET_CONFLICT_ALERT, dif::AURAL_STOP_ACKNOWLEDGED),
            (dif::NET_CONFLICT_ALERT, dif::AURAL_STOP_ALERT_CLOSED),
            (dif::NET_TERRAIN, dif::AURAL_STOP_ACKNOWLEDGED),
        ]
    );
    assert!(stopped.iter().all(|e| e.phase == dif::AURAL_STOP));
    // The stop is not repeated while the alerts stay listed or after they close.
    assert!(update(&mut book, NOW + 2 * S, &[suppressed, inhibited], &tracks).is_empty());
    assert!(update(&mut book, NOW + 3 * S, &[], &tracks).is_empty());
    assert_eq!(book.sounding(), 0);
}

// Derivation: 11 km apart with the first going north at 100 m/s and the second south at 100 m/s,
// the pair closes (not diverging). With the first going south and the second north it opens:
// diverging, so it does not sound, and an alert that opens so never has an event. A pair that
// sounds and then opens stops, diverging, once; one that closes again starts again, with the
// start of that frame and the same alert identity.
// REQ: OA-CA-083
#[test]
fn a_pair_that_is_diverging_never_sounds_and_one_that_opens_stops_once() {
    let mut book = AuralBook::new();
    let ca = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 2);
    let opening = pair(1, 2, -100_000, 100_000);
    let closing = pair(1, 2, 100_000, -100_000);
    assert!(update(&mut book, NOW, &[ca], &opening).is_empty());
    assert!(update(&mut book, NOW + S, &[ca], &opening).is_empty());
    let started = update(&mut book, NOW + 2 * S, &[ca], &closing);
    assert_eq!(phases(&started), [(dif::AURAL_START, 0)]);
    let stopped = update(&mut book, NOW + 3 * S, &[ca], &opening);
    assert_eq!(
        phases(&stopped),
        [(dif::AURAL_STOP, dif::AURAL_STOP_DIVERGING)]
    );
    assert_eq!(stopped[0].start_ns, NOW + 2 * S);
    assert!(update(&mut book, NOW + 4 * S, &[ca], &opening).is_empty());
    let again = update(&mut book, NOW + 5 * S, &[ca], &closing);
    assert_eq!(phases(&again), [(dif::AURAL_START, 0)]);
    assert_eq!(again[0].start_ns, NOW + 5 * S);
    assert_eq!(again[0].alert_start_ns, NOW, "the alert is the same one");
    // The Mode C intruder alert is a pair too.
    let mci = alert(dif::NET_MODE_C_INTRUDER, 1, 2, NOW, 0);
    let mut other = AuralBook::new();
    assert!(update(&mut other, NOW, &[mci], &opening).is_empty());
    let sounds = update(&mut other, NOW + S, &[mci], &closing);
    assert_eq!(sounds[0].kind, dif::AURAL_MODE_C_INTRUDER);
    assert_eq!(sounds[0].grade, 0, "a net without grades states none");
}

// Derivation: a terrain alert is one aircraft's and has no pair to be diverging; one that stands
// with the tracks of a pair that opens still sounds. A pair with a track the frame does not hold,
// or one it holds with no velocity, is not diverging and sounds.
// REQ: OA-CA-083
#[test]
fn terrain_is_never_diverging_and_a_pair_with_a_track_missing_or_unmoving_sounds() {
    let mut book = AuralBook::new();
    let opening = pair(1, 2, -100_000, 100_000);
    let terrain = alert(dif::NET_TERRAIN, 1, 0, NOW, 2);
    assert_eq!(update(&mut book, NOW, &[terrain], &opening).len(), 1);
    let ca = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 1);
    let mut missing = AuralBook::new();
    assert_eq!(update(&mut missing, NOW, &[ca], &opening[..1]).len(), 1);
    let mut no_velocity = opening;
    no_velocity[1].east_mmps = dif::NOT_PROVIDED_I32;
    let mut unknown = AuralBook::new();
    assert_eq!(update(&mut unknown, NOW, &[ca], &no_velocity).len(), 1);
    // An aircraft only the first reports hold (they follow the confirmed tracks and have no
    // velocity) is not looked for among them, and the pair sounds.
    let mut first_reports = vec![opening[0], track(3, 0, 0, 0, 0)];
    first_reports.push(track(
        2,
        401_000_000,
        -870_000_000,
        dif::NOT_PROVIDED_I32,
        dif::NOT_PROVIDED_I32,
    ));
    let mut late = AuralBook::new();
    assert_eq!(update(&mut late, NOW, &[ca], &first_reports).len(), 1);
}

// Derivation: only the nets the list names sound. A level bust, a route alert, a final monitor
// alert, a wake cue, a converging runway ghost, a probe and a special use airspace alert state no
// event; the order of the events is the order of the alerts and then the stops by identity.
// REQ: OA-CA-083
#[test]
fn only_the_nets_the_list_names_sound_and_the_events_are_in_the_alerts_order() {
    let mut book = AuralBook::new();
    let tracks = pair(1, 2, 100_000, -100_000);
    let mut alerts = Vec::new();
    for net in [
        dif::NET_LEVEL_BUST,
        dif::NET_ROUTE_CONFORMANCE,
        dif::NET_FINAL_MONITOR,
        dif::NET_WAKE_CUE,
        dif::NET_CONVERGING_RUNWAY,
        dif::NET_CONFLICT_PROBE,
        dif::NET_SPECIAL_USE_AIRSPACE,
    ] {
        alerts.push(alert(net, 1, 2, NOW, 3));
    }
    assert!(update(&mut book, NOW, &alerts, &tracks).is_empty());
    for net in [
        dif::NET_CONFLICT_ALERT,
        dif::NET_TERRAIN,
        dif::NET_MODE_C_INTRUDER,
    ] {
        assert!(kind_of_net(net).is_some());
    }
    let ordered = [
        alert(dif::NET_CONFLICT_ALERT, 7, 8, NOW, 1),
        alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 3),
        alert(dif::NET_TERRAIN, 5, 0, NOW, 2),
    ];
    let events = update(&mut book, NOW + S, &ordered, &tracks);
    let keys: Vec<(u8, u32)> = events.iter().map(|e| (e.net, e.key_a)).collect();
    assert_eq!(
        keys,
        [
            (dif::NET_CONFLICT_ALERT, 7),
            (dif::NET_CONFLICT_ALERT, 1),
            (dif::NET_TERRAIN, 5)
        ]
    );
    // All three close: the stops come by identity, net, then keys.
    let stops = update(&mut book, NOW + 2 * S, &[], &tracks);
    let keys: Vec<(u8, u32)> = stops.iter().map(|e| (e.net, e.key_a)).collect();
    assert_eq!(
        keys,
        [
            (dif::NET_CONFLICT_ALERT, 1),
            (dif::NET_CONFLICT_ALERT, 7),
            (dif::NET_TERRAIN, 5)
        ]
    );
    assert!(stops
        .iter()
        .all(|e| e.stop_reason == dif::AURAL_STOP_ALERT_CLOSED));
}

// Derivation: an alert of one pair that closes and one of the same pair that opens afterwards are
// two alerts (they differ in start), so the second starts a sound of its own at the frame it opens.
// REQ: OA-CA-083
#[test]
fn a_new_alert_of_the_same_pair_is_a_new_sound() {
    let mut book = AuralBook::new();
    let tracks = pair(1, 2, 100_000, -100_000);
    let first = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 2);
    let second = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW + 200 * S, 2);
    update(&mut book, NOW, &[first], &tracks);
    let events = update(&mut book, NOW + S, &[second], &tracks);
    assert_eq!(
        phases(&events),
        [
            (dif::AURAL_START, 0),
            (dif::AURAL_STOP, dif::AURAL_STOP_ALERT_CLOSED)
        ]
    );
    assert_eq!(events[0].alert_start_ns, NOW + 200 * S);
    assert_eq!(events[1].alert_start_ns, NOW);
}

// Derivation: `tracks_diverging` is `oa_ca::grade::pair_diverging` on the wire values: a velocity not
// stated says nothing of the motion (not diverging), an altitude stated for one aircraft leaves
// the vertical out, a vertical rate not stated with the altitudes cannot rule a closing out (not
// diverging), a level pair at one altitude that opens horizontally is diverging, and the
// upper aircraft descending to the lower one is not.
// REQ: OA-CA-083
#[test]
fn the_published_tracks_are_judged_by_the_engines_test_of_a_pair_moving_apart() {
    let opening = pair(1, 2, -100_000, 100_000);
    assert!(tracks_diverging(&opening[0], &opening[1]));
    // The north speed is not stated.
    let mut a = opening[0];
    a.north_mmps = dif::NOT_PROVIDED_I32;
    assert!(!tracks_diverging(&a, &opening[1]));
    // One altitude is not stated: the vertical is left out and the pair still opens.
    let mut b = opening[1];
    b.altitude_kind = dif::ALT_UNKNOWN;
    b.altitude_ft = dif::NO_ALTITUDE;
    assert!(tracks_diverging(&opening[0], &b));
    // Both altitudes, one vertical rate not stated: a closing cannot be ruled out.
    let mut c = opening[1];
    c.vertical_rate_fpm = dif::NOT_PROVIDED_I32;
    assert!(!tracks_diverging(&opening[0], &c));
    // The upper one (the second) at 1,000 ft above descending 1,000 ft/min against a level first.
    let mut upper = opening[1];
    upper.altitude_ft = 21_000;
    upper.vertical_rate_fpm = -1_000;
    assert!(!tracks_diverging(&opening[0], &upper));
    upper.vertical_rate_fpm = 1_000;
    assert!(tracks_diverging(&opening[0], &upper));
    // The same pair moving on one velocity keeps its distance: not diverging.
    let abreast = pair(1, 2, 100_000, 100_000);
    assert!(!tracks_diverging(&abreast[0], &abreast[1]));
}

// Derivation: an emergency alert is one aircraft's and has no grade. It sounds from the frame it is
// listed and goes on while it is; when the code leaves the emergency value the alert closes and the
// sound stops, reason alert closed, once. It is never diverging, whatever the tracks do, and the
// tracks need not be in the frame at all. A change of code is a new alert (the code is key_b): the
// old sound stops closed in the frame the new one starts.
// REQ: OA-CA-086
#[test]
fn an_emergency_code_sounds_until_the_code_leaves_the_value_and_is_never_diverging() {
    let mut book = AuralBook::new();
    let em = |code: u32, start: i64| dif::AlertRecord {
        mark_a: 5,
        ..alert(dif::NET_EMERGENCY_CODE, 5, code, start, 0)
    };
    // Two tracks that would be diverging as a pair are no matter to a one-aircraft alert; the
    // aircraft's own track is missing from the frame altogether.
    let moving_apart = pair(1, 2, -100_000, 100_000);
    let a = update(&mut book, NOW, &[em(0o7700, NOW)], &moving_apart);
    assert_eq!(phases(&a), [(dif::AURAL_START, 0)]);
    assert_eq!(a[0].kind, dif::AURAL_EMERGENCY_CODE);
    assert_eq!(
        (a[0].net, a[0].key_a, a[0].key_b, a[0].grade),
        (10, 5, 0o7700, 0)
    );
    let b = update(&mut book, NOW + S, &[em(0o7700, NOW)], &moving_apart);
    assert_eq!(phases(&b), [(dif::AURAL_CONTINUING, 0)]);
    assert_eq!(b[0].start_ns, NOW);
    // 7700 to 7500: one stop (closed) and one start, in the same frame.
    let c = update(&mut book, NOW + 2 * S, &[em(0o7500, NOW + 2 * S)], &[]);
    assert_eq!(
        phases(&c),
        [
            (dif::AURAL_START, 0),
            (dif::AURAL_STOP, dif::AURAL_STOP_ALERT_CLOSED)
        ]
    );
    assert_eq!((c[0].key_b, c[1].key_b), (0o7500, 0o7700));
    // The code leaves the value: the alert is gone and the sound stops once.
    let d = update(&mut book, NOW + 3 * S, &[], &[]);
    assert_eq!(
        phases(&d),
        [(dif::AURAL_STOP, dif::AURAL_STOP_ALERT_CLOSED)]
    );
    assert!(update(&mut book, NOW + 4 * S, &[], &[]).is_empty());
    assert_eq!(book.sounding(), 0);
}

// Derivation: the net takes the same acknowledgement rule as every net (an alert listed
// acknowledged is silent), though the engine has no entry that sets it for this net today.
// REQ: OA-CA-086
#[test]
fn an_emergency_alert_listed_acknowledged_is_silent_and_stops_acknowledged() {
    let mut book = AuralBook::new();
    let mut em = alert(dif::NET_EMERGENCY_CODE, 5, 0o7600, NOW, 0);
    assert_eq!(update(&mut book, NOW, &[em], &[]).len(), 1);
    em.ack = dif::ACK_ACKNOWLEDGED;
    let stop = update(&mut book, NOW + S, &[em], &[]);
    assert_eq!(
        phases(&stop),
        [(dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED)]
    );
}

/// A take-over between the frames before it and after it, `absent_ms` after the last one logged.
fn after_takeover(
    book: &mut AuralBook,
    at: i64,
    absent_ms: i64,
    alerts: &[dif::AlertRecord],
    tracks: &[dif::TrackRecord],
) -> Vec<dif::AuralEvent> {
    let number_past = u64::try_from(crate::host_faults::number_step(None, 0) + absent_ms).unwrap();
    let mut out = Vec::new();
    book.update((at, number_past), alerts, tracks, &mut out);
    out
}

const CLOSING: (i32, i32) = (100_000, -100_000);
const OPENING: (i32, i32) = (-100_000, 100_000);

fn moving(how: (i32, i32)) -> [dif::TrackRecord; 2] {
    pair(1, 2, how.0, how.1)
}

// Derivation: the engine dies after the cutoff at `NOW`. The pair's alert starts at the next one,
// which the standby steps and shows to nobody, and at the one after it the pair is diverging. The
// first frame a display has, 3 s after the last one logged, still says the sound, with the start it
// had; 6 s on, past the 2 s given a display, it stops for the diverging.
// REQ: OA-REG-139, OA-CA-083
#[test]
fn a_sound_that_came_due_in_a_cutoff_no_display_had_is_said_after_a_takeover() {
    let mut book = AuralBook::new();
    let ca = [alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW + S, 1)];
    update(&mut book, NOW, &[], &[]);
    let first = after_takeover(&mut book, NOW + S, 3_000, &ca, &moving(CLOSING));
    assert_eq!(phases(&first), [(dif::AURAL_START, 0)]);
    for second in [2, 3, 5] {
        let said = after_takeover(&mut book, NOW + second * S, 3_000, &ca, &moving(OPENING));
        assert_eq!(phases(&said), [(dif::AURAL_CONTINUING, 0)], "{second}");
        assert_eq!(said[0].start_ns, NOW + S);
    }
    let after = after_takeover(&mut book, NOW + 6 * S, 3_000, &ca, &moving(OPENING));
    assert_eq!(
        phases(&after),
        [(dif::AURAL_STOP, dif::AURAL_STOP_DIVERGING)]
    );
}

// Derivation: the old engine logged the sound's start and its stop for the diverging, and may have
// shown neither: it is said again, and a display that did have it knows it by the alert and the
// start. A sound that came due 2 s or more before the last cutoff logged was shown, and is not.
// REQ: OA-REG-139
#[test]
fn a_sound_the_old_engine_stopped_is_said_again_only_if_it_came_due_lately() {
    for (ago, said) in [(0, true), (1, true), (2, false)] {
        let mut book = AuralBook::new();
        let ca = [alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 1)];
        update(&mut book, NOW, &ca, &moving(CLOSING));
        for second in 1..=ago.max(1) {
            update(&mut book, NOW + second * S, &ca, &moving(OPENING));
        }
        let at = NOW + (ago.max(1) + 1) * S;
        let first = after_takeover(&mut book, at, 1_000, &ca, &moving(OPENING));
        // The last logged cutoff is `ago` or 1 s after the start.
        let due: &[(u8, u8)] = if said {
            &[(dif::AURAL_CONTINUING, 0)]
        } else {
            &[]
        };
        assert_eq!(phases(&first), due, "{ago}");
        assert!(first.iter().all(|e| e.start_ns == NOW));
    }
}

// Derivation: acknowledged, or gone, in the first frame of the engine that goes on: nothing is said.
// REQ: OA-REG-139
#[test]
fn an_acknowledged_alert_and_one_that_ended_in_the_gap_are_not_said_again() {
    for acknowledged in [true, false] {
        let mut book = AuralBook::new();
        let mut ca = alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 1);
        update(&mut book, NOW, &[ca], &moving(CLOSING));
        update(&mut book, NOW + S, &[ca], &moving(OPENING));
        ca.ack = dif::ACK_ACKNOWLEDGED;
        let alerts: &[dif::AlertRecord] = if acknowledged { &[ca] } else { &[] };
        let first = after_takeover(&mut book, NOW + 2 * S, 1_000, alerts, &moving(OPENING));
        assert_eq!(phases(&first), [], "{acknowledged}");
    }
}

// Derivation: a second take-over comes before any display had the first engine's frames: what was
// said again counts as due then, so the third engine says it too.
// REQ: OA-REG-139
#[test]
fn two_takeovers_in_a_row_say_the_sound_again() {
    let mut book = AuralBook::new();
    let ca = [alert(dif::NET_CONFLICT_ALERT, 1, 2, NOW, 1)];
    update(&mut book, NOW, &ca, &moving(CLOSING));
    let step = |book: &mut AuralBook, second: i64, takeovers: i64| {
        let number_past = (crate::host_faults::number_step(None, 0) + 8_000) * takeovers;
        let mut out = Vec::new();
        let at = NOW + second * S;
        let past = u64::try_from(number_past).unwrap();
        book.update((at, past), &ca, &moving(OPENING), &mut out);
        phases(&out)
    };
    let said = [(dif::AURAL_CONTINUING, 0)];
    assert_eq!(step(&mut book, 4, 1), said);
    assert_eq!(step(&mut book, 9, 1), said);
    // 12 s after the sound started: only its being said at 9 s makes it due lately.
    assert_eq!(step(&mut book, 12, 2), said);
}
