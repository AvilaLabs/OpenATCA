//! The rest of the surveillance as bytes, on sessions fed through their own events (OA-REG-155).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::input::{Identity, PositionAccuracy};
use crate::sua::{SuaArea, SuaSet, SuaStatus};
use oa_display::core::ctl_tools::CtlKind;
use oa_track_core::{tracker_config, tracker_decode, tracker_encode};

#[path = "rest_state_entry_tests.rs"]
mod entries;

const A: u32 = 0x10_0001;
const B: u32 = 0x10_0002;
const C: u32 = 0x10_0003;
const D: u32 = 0x10_0004;
const E: u32 = 0x10_0005;

fn view() -> SurveillanceConfig {
    SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 100.0,
    }
}

fn bare() -> Surveillance {
    let model = crate::cli::synthetic_model().unwrap();
    surveillance_new(model, view()).unwrap()
}

fn areas() -> SuaSet {
    let area = SuaArea {
        id: crate::sua::parse_id("R-1").unwrap(),
        name: "R-1".to_owned(),
        start: SuaStatus::Unknown,
        status: SuaStatus::Unknown,
        explicit: false,
        rings: vec![vec![
            (411_000_000, -871_000_000),
            (412_000_000, -871_000_000),
            (411_000_000, -869_000_000),
        ]],
        volumes_left_out: 0,
        schedule: None,
        from_schedule: false,
        hold: None,
    };
    SuaSet::from_areas(vec![area]).with_expire(1)
}

/// A session as the run's settings make it, with its special areas.
fn made() -> Box<Surveillance> {
    let mut s = Box::new(bare());
    surveillance_enable_sua(&mut s, areas()).unwrap();
    s
}

fn event(second: i64, sequence: u64, address: u32, kind: EventKind) -> NormalizedEvent {
    let time = second * SECOND_NS;
    NormalizedEvent {
        receipt_ns: time,
        input_receipt_ns: time,
        source_ns: time,
        sequence,
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: match kind {
                EventKind::Position { .. } => u128::from(address),
                _ => 0,
            },
            aircraft_address: address,
        },
        centre: *b"TEST",
        kind,
    }
}

fn position(lon_e7: i32, alt_ft: i32, callsign: Option<[u8; 8]>) -> EventKind {
    EventKind::Position {
        latitude_e7: 410_000_000,
        longitude_e7: lon_e7,
        altitude_ft: Some(alt_ft),
        east_mmps: 0,
        north_mmps: 0,
        vertical_rate_fpm: Some(0),
        track_callsign: callsign,
        accuracy: PositionAccuracy::FIXED_10M,
        squawk: None,
    }
}

/// The reports of one second: A descends; B is lost after 10 s and returns at 60 s; C states two
/// callsigns and two places in turn; D reports once; E goes to the ground; A declares an emergency;
/// the flight feed goes down at 15 s and comes back at 30 s.
fn reports(second: i64) -> Vec<(u32, EventKind)> {
    let alt = 20_000 - 20 * i32::try_from(second).unwrap();
    let mut rows = vec![(A, position(-870_000_000, alt, Some(*b"UAL1\0\0\0\0")))];
    if second <= 10 || second >= 60 {
        rows.push((B, position(-875_000_000, 21_000, Some(*b"SWA2\0\0\0\0"))));
    }
    let odd = (second / 4) % 2 == 1;
    let (lon, name) = if odd {
        (-858_000_000, *b"DAL2\0\0\0\0")
    } else {
        (-865_000_000, *b"AAL3\0\0\0\0")
    };
    rows.push((C, position(lon, 22_000, Some(name))));
    if second == 19 {
        rows.push((D, position(-880_000_000, 23_000, None)));
    }
    if second <= 12 {
        rows.push((E, position(-862_000_000, 1_000, None)));
    }
    if second == 13 {
        rows.push((E, EventKind::Ground));
    }
    if second % 8 == 2 && second < 50 {
        rows.push((A, EventKind::EmergencyStatus { status: 1 }));
    }
    rows
}

fn cutoff(s: &mut Surveillance, second: i64) -> SurveillanceFrame {
    cutoff_with(s, second, None)
}

/// [`cutoff`] with one report more.
fn cutoff_with(
    s: &mut Surveillance,
    second: i64,
    more: Option<(u32, EventKind)>,
) -> SurveillanceFrame {
    let time = second * SECOND_NS;
    surveillance_begin(s, time).unwrap();
    let mut sequence = u64::try_from(second).unwrap() * 100;
    for (address, kind) in reports(second).into_iter().chain(more) {
        sequence += 1;
        let event = event(second, sequence, address, kind);
        surveillance_event(s, &event).unwrap();
    }
    if second == 15 || second == 30 {
        let mut feed = event(
            second,
            sequence + 1,
            A,
            EventKind::FeedState {
                available: second == 30,
                reason: 0,
            },
        );
        feed.source = SourceKind::Flight;
        surveillance_event(s, &feed).unwrap();
    }
    surveillance_finish(s, None).unwrap()
}

/// Twenty cutoffs, then everything a controller and the runtime set between two of them.
fn original() -> Box<Surveillance> {
    let mut s = made();
    let id = crate::sua::parse_id("R-1").unwrap();
    for second in 1..=20 {
        cutoff(&mut s, second);
        if second == 10 {
            let set = s.sua.as_deref_mut().unwrap();
            set.set(&id, SuaStatus::Active).unwrap();
            set.set_held(&id, SuaStatus::Inactive, second * SECOND_NS, 7)
                .unwrap();
        }
    }
    for entry in [
        CtlCommand::Line(Anchor::Target(A), Anchor::Target(C)),
        CtlCommand::Halo(A, 50),
        CtlCommand::Trail(3),
        CtlCommand::Look(*b"ZAU12\0\0\0"),
    ] {
        surveillance_ctl_apply(&mut s, entry).unwrap();
    }
    s.pointout_pending = vec![crate::commands::PendingPointOut {
        address: A,
        from: *b"SECTOR1\0",
        to: *b"SECTOR2\0",
    }];
    s.pointout_unrecorded = vec![(*b"SECTOR1\0", *b"SECTOR2\0")];
    s.scope_sectors = Some(vec![*b"SECTOR2\0"]);
    surveillance_set_flight_status(&mut s, vec![(A, true)]);
    s.notice_hold = Some("HOLDS 2".to_owned());
    s.notice_log_behind = Some(9);
    s.notice_route = Some(crate::route_conform::RouteStatus {
        raised: vec!["DAL22".to_owned()],
        changed: Vec::new(),
        put_off: 2,
    });
    s
}

fn bytes(s: &Surveillance) -> Vec<u8> {
    let mut enc = Enc::new();
    rest_state_encode(s, &mut enc).unwrap();
    enc.bytes
}

fn read(into: &mut Surveillance, written: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(written);
    rest_state_decode(into, &mut dec)?;
    dec.finish()
}

/// The tracker and the alert nets, each carried by its own bytes.
fn carry_others(from: &Surveillance, into: &mut Surveillance) {
    let mut enc = Enc::new();
    tracker_encode(from.trk(), &mut enc);
    let config = tracker_config(from.trk());
    let tracker = tracker_decode(config, &mut Dec::new(&enc.bytes)).unwrap();
    into.tracks = Tracks::Own(tracker);
    let part = |part: usize| {
        let mut enc = Enc::new();
        alert_state::encode(from, part, &mut enc);
        enc.bytes
    };
    let written = part(0);
    let mut dec = Dec::new(&written);
    into.ca = oa_ca::ca_decode(&oa_ca::ca_config(&into.ca), &mut dec).unwrap();
    oa_ca::alert_log_decode(&mut into.alerts, &mut dec).unwrap();
    oa_ca::event_log_decode(&mut into.events, &mut dec).unwrap();
    oa_safety::net::state_table_decode(&mut into.states, &mut Dec::new(&part(1))).unwrap();
    oa_safety::inhibit::inhibit_table_decode(&mut into.inhibits, &mut Dec::new(&part(2))).unwrap();
    let marks = part(4);
    into.emergency_marks =
        crate::emergency_marks::emergency_table_decode(&mut Dec::new(&marks)).unwrap();
    alert_state::level_bust_decode(
        into.profile.max_tracks,
        &mut into.alt_conform,
        &mut into.alt_raised,
        &mut into.ground,
        &mut Dec::new(&part(5)),
    )
    .unwrap();
}

fn resumed(from: &Surveillance) -> Box<Surveillance> {
    let mut into = made();
    read(&mut into, &bytes(from)).unwrap();
    carry_others(from, &mut into);
    into
}

// The bytes of a session with each kind of state written are read back as a session that writes
// the same bytes. A field written and not read back differs here.
// REQ: OA-REG-155
#[test]
fn the_state_read_back_writes_the_same_bytes() {
    let first = original();
    assert!(!first.track_callsigns.is_empty() && !first.identity.is_empty());
    assert!(!first.controls_view.emergency_open.is_empty());
    assert!(!first.ground_transitions.is_empty() && !first.adsb_emergency.is_empty());
    let written = bytes(&first);
    let mut back = made();
    read(&mut back, &written).unwrap();
    assert_eq!(bytes(&back), written);
}

// The session read back and the original get the same commands and 60 further cutoffs, in which
// the flight feed comes back, B is dropped and returns, the special area's INACTIVE expires and
// the feed's interval is learnt. A field a later frame reads that the state leaves out makes a
// frame or the next state differ.
// REQ: OA-REG-155
#[test]
fn the_session_read_back_goes_on_as_the_original_does() {
    let mut first = original();
    let mut back = resumed(&first);
    for s in [&mut first, &mut back] {
        surveillance_ctl_apply(s, CtlCommand::Sep(A, C)).unwrap();
    }
    let mut expired = 0;
    let mut dropped = 0;
    for second in 21..=80 {
        let time = second * SECOND_NS;
        let ended = first.sua.as_deref_mut().unwrap().advance(time);
        assert_eq!(back.sua.as_deref_mut().unwrap().advance(time), ended);
        expired += ended.len();
        let expected = cutoff(&mut first, second);
        let got = cutoff(&mut back, second);
        dropped += expected.track_loss.tracks_dropped;
        assert_eq!(format!("{got:?}"), format!("{expected:?}"), "{second} s");
        assert_eq!(bytes(&back), bytes(&first), "{second} s");
    }
    assert_eq!(expired, 1, "the special area's INACTIVE ended");
    assert!(dropped > 0, "a track was lost");
    assert!(first.feed_interval.interval_ns() > 0, "a rate was learnt");
    for s in [&mut first, &mut back] {
        surveillance_ctl_apply(s, CtlCommand::Clear(CtlKind::All)).unwrap();
    }
    assert_eq!(bytes(&back), bytes(&first));
}

// Each table longer than the reader's room, a text longer than a strip line and an unknown tag are
// refused by the field's name.
// REQ: OA-REG-155
#[test]
fn what_the_reader_has_no_room_for_is_refused_by_name() {
    type Spoil = fn(&mut Surveillance, usize);
    let cases: [(&str, Spoil); 9] = [
        ("held_reports", |s, max| {
            s.held_reports = vec![(A, 1); max + 9]
        }),
        ("outage_tracks", |s, max| {
            s.outage_tracks = Some(vec![A; max + 1]);
        }),
        ("notice_hold", |s, _| s.notice_hold = Some("H".repeat(5000))),
        ("notice_alt", |s, max| {
            s.notice_alt = vec![String::new(); max + 1]
        }),
        ("scope_sectors", |s, max| {
            s.scope_sectors = Some(vec![[0; 8]; max + 1]);
        }),
        ("pointout_unrecorded", |s, max| {
            s.pointout_unrecorded = vec![([0; 8], [1; 8]); max + 1];
        }),
        ("emergency_open", |s, max| {
            s.controls_view.emergency_open = vec![(A, 0); max + 1];
        }),
        ("flight_status", |s, max| {
            s.controls_view.flight_status = vec![(A, true); max + 1];
        }),
        ("sua.configured", |s, _| s.sua = None),
    ];
    for (field, spoil) in cases {
        let mut s = made();
        let max = s.profile.max_tracks;
        spoil(&mut s, max);
        let written = bytes(&s);
        let refusal = read(&mut made(), &written);
        assert_eq!(refusal, Err(CodecError::BadValue(field)), "{field}");
    }
    let anchor = anchor_decode(&mut Dec::new(&[9]));
    assert_eq!(anchor, Err(CodecError::BadValue("ctl.anchor")));
    let mut enc = Enc::new();
    enc.usize(1);
    enc.u8(9);
    let entry = ctl_decode(&mut made(), &mut Dec::new(&enc.bytes));
    assert_eq!(entry, Err(CodecError::BadValue("ctl")));
    let written = bytes(&made());
    assert!(read(&mut made(), &written[..written.len() - 1]).is_err());
}

/// A new session given `enable` is refused by `name` as a writer and as a reader of `written`.
fn refused_as(name: &'static str, written: &[u8], enable: &dyn Fn(&mut Surveillance)) {
    let mut s = Box::new(bare());
    enable(&mut s);
    let mut enc = Enc::new();
    assert_eq!(rest_state_encode(&s, &mut enc), Err(name), "{name}");
    assert!(enc.bytes.is_empty(), "{name}");
    let refusal = read(&mut s, written);
    assert_eq!(refusal, Err(CodecError::BadValue(name)), "{name}");
}

// The scope's brightness, centre and range are the writer's after a read, so that a sign-out
// then saves them and not the reader's defaults. No session can take a viewing profile yet, so
// one in the bytes is refused.
// REQ: OA-REG-155
#[test]
fn a_session_read_back_has_the_writers_scope_settings() {
    let mut s = made();
    surveillance_set_brightness(&mut s, Some(80)).unwrap();
    surveillance_set_view(&mut s, 415_000_000, -880_000_000, 60.0).unwrap();
    let written = bytes(&s);
    let mut into = made();
    let given = surveillance_current_preferences(&into);
    read(&mut into, &written).unwrap();
    let kept = surveillance_current_preferences(&s);
    assert_ne!(given, kept);
    assert_eq!(surveillance_current_preferences(&into), kept);
    let (frame, again) = (cutoff(&mut s, 1), cutoff(&mut into, 1));
    assert_eq!(format!("{again:?}"), format!("{frame:?}"));
    let mut sized = made();
    sized.profile.pitch_um = Some(270);
    sized.profile.distance_mm = Some(700);
    assert_eq!(
        read(&mut made(), &bytes(&sized)),
        Err(CodecError::BadValue("viewing profile"))
    );
}

// A mode C intruder pair open across the state keeps the time it was first seen, which a
// controller's suppression names; a reader without the monitor has no room for it.
// REQ: OA-REG-155
#[test]
fn an_intruder_pair_open_across_the_state_keeps_when_it_was_first_seen() {
    let mut frame = crate::mci_session::MciFrame::default();
    frame.alerts.push(crate::mci_session::MciAlert {
        controlled: 0xA00002,
        untracked: 0xA00001,
        state: oa_terminal_aids::mci::State::Inside,
        h_miss_m: 100.0,
    });
    let mut s = made();
    surveillance_keep_withheld_rows(&mut s, true);
    surveillance_set_mci(&mut s, &frame, 5 * SECOND_NS);
    let written = bytes(&s);
    let mut into = made();
    surveillance_keep_withheld_rows(&mut into, true);
    read(&mut into, &written).unwrap();
    surveillance_set_mci(&mut into, &frame, 9 * SECOND_NS);
    let open = McOpen {
        lo: 0xA00001,
        hi: 0xA00002,
        start_ns: 5 * SECOND_NS,
    };
    assert_eq!(into.controls_view.mci_open, [open]);
    assert_eq!(
        read(&mut made(), &written),
        Err(CodecError::BadValue("mci_open"))
    );
}

// A session with a kind of state no part writes is refused by that kind's name, and nothing is
// written; so is the reader that would take it.
// REQ: OA-REG-155
#[test]
fn a_kind_of_state_not_written_yet_is_refused_by_name() {
    let written = bytes(&Box::new(bare()));
    refused_as("weather staged", &written, &|s| {
        s.weather_input.staged = Some(([0; 32], Err("unread".to_owned())));
    });
    refused_as("neighbour", &written, &|s| s.neighbours.lost.push(*b"ZKC1"));
    refused_as("failed", &written, &|s| s.failed = true);
}

// Weather of another setup, or on one side only, is refused by name, and a pairing the same.
// REQ: OA-REG-155
#[test]
fn weather_or_a_pairing_the_reader_does_not_have_the_same_is_refused_by_name() {
    let weather = |mode| {
        let mut s = Box::new(bare());
        let setup = crate::weather::WeatherSetup::new(mode);
        surveillance_enable_weather(&mut s, setup).unwrap();
        s
    };
    let drawn = bytes(&weather(oa_wx::Mode::EnRoute));
    let none = bytes(&Box::new(bare()));
    let refused = |field| Err(CodecError::BadValue(field));
    let mut other = weather(oa_wx::Mode::Terminal);
    assert_eq!(read(&mut other, &drawn), refused("weather.setup"));
    assert_eq!(read(&mut Box::new(bare()), &drawn), refused("weather"));
    let mut other = weather(oa_wx::Mode::EnRoute);
    assert_eq!(read(&mut other, &none), refused("weather"));
    let mut paired = Box::new(bare());
    surveillance_enable_crda(&mut paired).unwrap();
    assert_eq!(read(&mut paired, &none), refused("runway pairing"));
    let written = bytes(&paired);
    assert_eq!(
        read(&mut Box::new(bare()), &written),
        refused("runway pairing")
    );
}
