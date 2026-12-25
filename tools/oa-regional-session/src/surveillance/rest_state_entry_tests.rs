//! Track entries and a minimum below 5 NM across the state (OA-REG-155), on sessions fed through
//! their own events, commands and radar calls.

use super::*;
use crate::radar_input::{RadarReport, RadarSites, SensorFeed, MAX_RADAR_TABLE_SITES};
use crate::separation_mode::state::separation_decode;
use crate::separation_mode::{Basis, SeparationMode, SeparationSettings};
use crate::track_control::{
    parse_file, AcqConfig, CoastPoint, Facts, FlightFacts, TrackCommand, TrackOp,
};

const F: u32 = 0x10_0006;

/// An area over A and B, and one away from every report.
fn area_file(east: &str) -> AcqConfig {
    let text = format!(
        "AREA NORTH 40.9,-87.6 40.9,{east} 41.1,{east} 41.1,-87.6\n\
         AREA SOUTH 39.0,-87.6 39.0,-86.9 39.2,-86.9 39.2,-87.6\n"
    );
    parse_file(text.as_bytes()).unwrap()
}

/// A session as the run's settings make it, with its area file.
fn entered() -> Box<Surveillance> {
    let mut s = made();
    let capacity = s.profile.max_tracks;
    s.control
        .install_areas(&area_file("-86.9"), capacity)
        .unwrap();
    s
}

/// A frame with what the runtime does of the entries around it.
fn entries_step(s: &mut Surveillance, second: i64) -> SurveillanceFrame {
    // F appears inside the northern area at 40 s.
    let late = (second >= 40).then(|| (F, position(-872_000_000, 18_000, None)));
    let frame = cutoff_with(s, second, late);
    let now = second * SECOND_NS;
    surveillance_refresh_control(s, now, &|_| Some((A, 0o1200)), &|_| true);
    // The coast track's aircraft is B, which comes back at 60 s.
    let back = second >= 60 && surveillance_track_live(s, B);
    s.control.refresh_coasts(|a| back && a == B, |_| true);
    let points: Vec<CoastPoint> = s
        .control
        .coasts()
        .iter()
        .map(|c| CoastPoint {
            callsign: c.callsign,
            lat_e7: c.lat_e7,
            lon_e7: c.lon_e7,
            age_s: u32::try_from(second).unwrap(),
            speed_kt: c.speed_kt,
            at_route_end: false,
        })
        .collect();
    s.control.set_coast_points(points.into_iter());
    frame
}

fn enter(s: &mut Surveillance, second: i64, op: TrackOp, address: u32, gufi: u128) {
    let command = TrackCommand {
        principal: 1,
        time_ns: second * SECOND_NS,
        op,
        address,
        gufi,
    };
    let facts = Facts {
        flight: Some(FlightFacts {
            owner: *b"SECTOR1\0",
            owner_in_doubt: false,
            plan_state: oa_flight::ST_ACTIVE,
            address: if matches!(op, TrackOp::Coast { .. }) {
                B
            } else {
                address
            },
            code: 0o1200,
        }),
        ..Facts::default()
    };
    s.control.apply(&command, &facts).unwrap();
}

/// Twenty frames, then one of each entry.
fn with_entries() -> Box<Surveillance> {
    let mut s = entered();
    for second in 1..=20 {
        entries_step(&mut s, second);
    }
    let callsign = *b"UAL1\0\0\0\0";
    let coast = TrackOp::Coast {
        callsign,
        lat_e7: 410_000_000,
        lon_e7: -875_000_000,
        age_s: 30,
        speed_kt: 420,
    };
    let area = TrackOp::Area {
        id: *b"SOUTH\0\0\0",
        on: false,
    };
    let start = TrackOp::StartAt {
        lat_e7: 410_000_000,
        lon_e7: -858_000_000,
    };
    let tag_at = TrackOp::TagAt {
        callsign,
        lat_e7: 410_000_000,
        lon_e7: -880_000_000,
    };
    enter(&mut s, 20, TrackOp::Suspend, A, 1);
    enter(&mut s, 20, TrackOp::Tag { callsign, key: C }, 0, 2);
    enter(&mut s, 20, TrackOp::Release, E, 3);
    enter(&mut s, 20, coast, 0, 4);
    enter(&mut s, 20, area, 0, 0);
    enter(&mut s, 20, start, 0, 0);
    enter(&mut s, 20, tag_at, 0, 5);
    s.control.note_join_refused();
    s
}

fn read_back(from: &Surveillance, mut into: Box<Surveillance>) -> Box<Surveillance> {
    read(&mut into, &bytes(from)).unwrap();
    carry_others(from, &mut into);
    into
}

// A session with a mark, a tag, a release, a coast track, an area turned off and aircraft acquired
// is read back and both go on: the coast track ends when its aircraft returns, and an aircraft
// that appears later is acquired. An entry left out of the bytes makes a frame or the next state differ.
// REQ: OA-REG-155
#[test]
fn a_session_with_track_entries_read_back_goes_on_as_the_original_does() {
    let mut first = with_entries();
    let mut back = read_back(&first, entered());
    assert_eq!(bytes(&back), bytes(&first));
    let acquired = first.control.counts().acquired_by_area;
    assert!(acquired > 0 && first.control.coasts().len() == 1);
    assert!(first.control.is_suspended(A));
    for second in 21..=80 {
        let expected = entries_step(&mut first, second);
        let got = entries_step(&mut back, second);
        assert_eq!(format!("{got:?}"), format!("{expected:?}"), "{second} s");
        assert_eq!(bytes(&back), bytes(&first), "{second} s");
    }
    let counts = first.control.counts();
    assert_eq!(counts.coast_handed_over, 1, "the coast track ended");
    assert!(counts.acquired_by_area > acquired, "one more was acquired");
}

/// A preset with a 3 NM volume over the synthetic area and a default of `default_m`.
fn three_mile(default_m: u32) -> Surveillance {
    let preset = format!(
        "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,{default_m},300\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\nvolume=box,400000000,420000000,-880000000,-860000000,-2000,60000,5556,1000\n"
    );
    let parsed = oa_ca::ca_preset_parse(preset.as_bytes(), "ZAU").unwrap();
    surveillance_new_with_profile_and_ca(
        crate::cli::synthetic_model().unwrap(),
        view(),
        DEFAULT_SURVEILLANCE_PROFILE,
        Some((&parsed, oa_sha256::sha256(preset.as_bytes()))),
    )
    .unwrap()
}

const SETTINGS: SeparationSettings = SeparationSettings {
    basis: Basis::Radar,
    adsb_validated: false,
    feed_labels_non_direct: true,
};

fn radar_session() -> Box<Surveillance> {
    let mut s = Box::new(three_mile(1300));
    surveillance_set_separation(&mut s, SETTINGS);
    s
}

fn sites() -> RadarSites {
    let text = format!(
        "{}\n1\t0\tR\t41.0\t-87.0\t30.0\t5\t200\t0\t0\n",
        crate::radar_input::SITES_HEADER
    );
    crate::radar_input::parse_sites(text.as_bytes()).unwrap()
}

/// Two aircraft 4 NM apart at one altitude: inside 5 NM, outside 3.
const PAIR: [(u32, i32); 2] = [(A, -870_000_000), (B, -869_118_000)];

/// The radar call of one second: a plot of each every scan until the radar goes stale at 36 s,
/// and at 16 s one plot of a third aircraft received too late.
fn radar(s: &mut Surveillance, second: i64) {
    let plot = |(address, lon_e7): (u32, i32), late| RadarReport {
        address,
        sensor: 0,
        time_ns: second * SECOND_NS,
        lat_e7: 410_000_000,
        lon_e7,
        alt_ft: oa_track::radar::NONE_ALT,
        late,
    };
    let mut plots = Vec::new();
    if second <= 36 && second % 5 == 1 {
        plots.extend(PAIR.map(|at| plot(at, false)));
    }
    if second == 16 {
        plots.push(plot((C, -865_000_000), true));
    }
    let marker = (second <= 36).then_some(second * SECOND_NS);
    let sites = sites();
    surveillance_set_radar(
        s,
        Some(&sites),
        &plots,
        &[SensorFeed::Up],
        &[marker],
        second * SECOND_NS,
    );
}

fn radar_frame(s: &mut Surveillance, second: i64) -> SurveillanceFrame {
    surveillance_begin(s, second * SECOND_NS).unwrap();
    for (k, (address, lon_e7)) in (1..).zip(PAIR) {
        let kind = position(lon_e7, 10_000, None);
        let sequence = u64::try_from(second).unwrap() * 100 + k;
        surveillance_event(s, &event(second, sequence, address, kind)).unwrap();
    }
    surveillance_finish(s, None).unwrap()
}

fn alerts_open(s: &Surveillance, second: i64) -> usize {
    ca_shown_open(&s.ca, second * SECOND_NS).len()
}

// A pair 4 NM apart is eligible for 3 NM while the radar gives its plots. The state is taken with
// plots given and not yet applied; the radar then goes stale, the minimum in use becomes 5 NM and
// the pair alerts, in the session read back as in the original.
// REQ: OA-REG-155
#[test]
fn a_session_on_three_miles_read_back_goes_on_as_the_original_does() {
    let mut first = radar_session();
    for second in 1..=20 {
        radar(&mut first, second);
        radar_frame(&mut first, second);
    }
    assert!(first.separation.is_eligible(A) && first.separation.is_eligible(B));
    assert_eq!(alerts_open(&first, 20), 0);
    radar(&mut first, 21);
    let mut back = read_back(&first, radar_session());
    assert_eq!(bytes(&back), bytes(&first));
    for second in 21..=80 {
        if second > 21 {
            radar(&mut first, second);
            radar(&mut back, second);
        }
        let expected = radar_frame(&mut first, second);
        let got = radar_frame(&mut back, second);
        assert_eq!(format!("{got:?}"), format!("{expected:?}"), "{second} s");
        assert_eq!(bytes(&back), bytes(&first), "{second} s");
    }
    assert!(!first.separation.is_eligible(A), "the radar went stale");
    assert!(alerts_open(&first, 80) > 0, "the pair is inside 5 NM");
}

// A reader whose run was given another area file or none, another minimum, or other separation
// settings is refused by name.
// REQ: OA-REG-155
#[test]
fn a_reader_of_another_run_is_refused_by_name() {
    let written = bytes(&entered());
    let refused = |mut into: Box<Surveillance>, written: &[u8]| read(&mut into, written).err();
    let mut other = made();
    let capacity = other.profile.max_tracks;
    other
        .control
        .install_areas(&area_file("-86.8"), capacity)
        .unwrap();
    let area = Some(CodecError::BadValue("control.areas_sha256"));
    assert_eq!(refused(other, &written), area);
    assert_eq!(refused(made(), &written), area);
    assert_eq!(refused(entered(), &bytes(&made())), area);
    let written = bytes(&radar_session());
    let mut other = Box::new(three_mile(1400));
    surveillance_set_separation(&mut other, SETTINGS);
    let minimum = Some(CodecError::BadValue("separation minimum"));
    assert_eq!(refused(other, &written), minimum);
    let unset = Box::new(three_mile(1300));
    let settings = Some(CodecError::BadValue("separation.settings"));
    assert_eq!(refused(unset, &written), settings);
}

// A table over its bound is refused by the writer with nothing appended, and a reader with less
// room than the writer refuses the table by name.
// REQ: OA-REG-155
#[test]
fn a_table_of_the_mode_over_its_bound_is_refused_by_name() {
    let mut s = radar_session();
    for second in 1..=2 {
        radar(&mut s, second);
        radar_frame(&mut s, second);
    }
    let mut enc = Enc::new();
    crate::separation_mode::state::separation_encode(&s.separation, &mut enc);
    let mut small = SeparationMode::new(s.separation.config(), 1);
    small.set_settings(SETTINGS);
    assert_eq!(
        separation_decode(&mut small, &mut Dec::new(&enc.bytes)),
        Err(CodecError::BadValue("separation.last"))
    );
    let feeds = vec![SensorFeed::Up; MAX_RADAR_TABLE_SITES + 1];
    surveillance_set_radar(&mut s, None, &[], &feeds, &[], 3 * SECOND_NS);
    let mut enc = Enc::new();
    assert_eq!(rest_state_encode(&s, &mut enc), Err("separation.feeds"));
    assert!(enc.bytes.is_empty());
}
