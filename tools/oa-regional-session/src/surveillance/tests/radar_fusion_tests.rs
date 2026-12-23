//! Radar fusion in the session (OA-REG-098, OA-DSP-144): fused and radar-only tracks reach the
//! conflict alert and the scope, the two-aircraft tag and the registration notices are drawn, a
//! session with no radar is untouched, and the same inputs give the same frames.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::{parse_sites, RadarRow, RadarSites, SITES_HEADER};
use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, ms_to_time128, Block, Mode3a, SourceId};
use oa_display::core::safety::{FeedState, FeedStatus};
use oa_track::fusion_params::KEY_RADAR_BASE;
use oa_track::radar::{polar_of, radar_geom};
use std::collections::BTreeSet;

mod late_sources_tests;

/// Altitude evidence with no reported rate.
fn baro_evidence(source_ns: i64, alt_ft: i32) -> BaroEvidence {
    BaroEvidence {
        own: oa_msaw::OwnRate::new(source_ns, alt_ft, None),
    }
}

const ADDRESS: u32 = 0xABC123;
/// East speed of the test aircraft, metres a second, and the degrees of longitude it makes a
/// second at 41 degrees north (cos 41 = 0.7547; 111,320 m a degree).
const SPEED_MPS: f64 = 200.0;
const DEG_LON_PER_S: f64 = SPEED_MPS / (111_320.0 * 0.7547);

pub(super) fn sites() -> RadarSites {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n1\t1\tB\t41.50000\t-86.20000\t30.0\t5\t200\t0.000\t0.00000\n"
    );
    parse_sites(text.as_bytes()).expect("test site table")
}

/// The position of an aircraft that is at 41 N, 87 W at 1 s and flies east.
fn at(second: f64, lat_offset_deg: f64, lon_offset_deg: f64) -> (f64, f64) {
    (
        41.0 + lat_offset_deg,
        -87.0 + lon_offset_deg + DEG_LON_PER_S * (second - 1.0),
    )
}

/// One CAT048 row of site `site` seeing a point at `t_ns`: polar position in the record's units,
/// with the flight level field `raw` (quarter flight levels; 400 is FL100).
pub(super) fn plot_row_at(
    sites: &RadarSites,
    site: usize,
    t_ns: i64,
    seen: (f64, f64),
    code: Option<u16>,
    raw: i16,
) -> RadarRow {
    plot_row_from(sites, site, t_ns, seen, (None, code), raw)
}

/// The same with the Mode S address the record gives, before the code.
fn plot_row_from(
    sites: &RadarSites,
    site: usize,
    t_ns: i64,
    (lat, lon): (f64, f64),
    (address, code): (Option<u32>, Option<u16>),
    raw: i16,
) -> RadarRow {
    let list = sites.fusion_sites();
    let g = radar_geom(&list[site]);
    let (range_m, az) = polar_of(&g, lat, lon, 10_000.0 * 0.3048);
    let ms = u32::try_from(t_ns / 1_000_000).unwrap();
    let row = &sites.rows()[site];
    let rec = Cat048 {
        source: SourceId {
            sac: row.sac,
            sic: row.sic,
        },
        time_of_day: Some(ms_to_time128(ms)),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar {
            rho: (range_m / 7.234375).round() as u16,
            theta: ((az / 360.0 * 65_536.0).round() as u32 % 65_536) as u16,
        }),
        mode3a: code.map(|code| Mode3a {
            code,
            garbled: false,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw,
        }),
        address,
        ..Cat048::default()
    };
    RadarRow {
        receipt_ns: t_ns,
        sac: row.sac,
        sic: row.sic,
        block: encode_block(&Block::Cat048(vec![rec])).unwrap(),
    }
}

/// The plots of the two radars of `count` aircraft over `seconds`, in receipt order. Radar A
/// scans on the 5 s grid from 1 s and B on the same instants from 6 s. Each aircraft is
/// `(lat offset, lon offset, eastward)`. The times between seconds are left out: a plot received
/// with its own time between two frames arrives after its second.
fn plots(
    sites: &RadarSites,
    seconds: i64,
    aircraft: &[(f64, f64, f64)],
    codes: [Option<u16>; 2],
) -> Vec<RadarRow> {
    plots_at(sites, seconds, aircraft, codes, 400)
}

/// [`plots`] with the flight level field `raw` on every plot.
fn plots_at(
    sites: &RadarSites,
    seconds: i64,
    aircraft: &[(f64, f64, f64)],
    codes: [Option<u16>; 2],
    raw: i16,
) -> Vec<RadarRow> {
    let mut rows = Vec::new();
    for tenth in (10..=seconds * 10).step_by(25) {
        for (site, code) in codes.iter().enumerate() {
            let t = tenth + if site == 1 { 25 } else { 0 };
            if t % 10 != 0 {
                continue;
            }
            let t_ns = t * 100_000_000;
            for &(dlat, dlon, east) in aircraft {
                let second = t as f64 / 10.0;
                let (lat, lon) = at(second, dlat, dlon);
                let lon = lon + (east - 1.0) * DEG_LON_PER_S * (second - 1.0);
                rows.push(plot_row_at(sites, site, t_ns, (lat, lon), *code, raw));
            }
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    rows
}

fn adsb_event(
    second: i64,
    address: u32,
    (lat, lon): (f64, f64),
    east_mmps: i32,
) -> NormalizedEvent {
    let t = second * SECOND_NS;
    let mut event = position(
        t,
        t,
        address,
        u64::try_from(second).unwrap() * 100 + u64::from(address & 0xff),
    );
    event.identity.flight_gufi = u128::from(address);
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        east_mmps: east,
        ..
    } = &mut event.kind
    {
        *latitude_e7 = (lat * 1e7).round() as i32;
        *longitude_e7 = (lon * 1e7).round() as i32;
        *altitude_ft = Some(10_000);
        *east = east_mmps;
    }
    event
}

fn radar_session(registration: bool) -> Surveillance {
    attached(new_surveillance(), registration)
}

/// A session on the 1920 x 1080 frame the facility displays are, where the strip has room for the
/// notices under the alert lines.
fn big_radar_session(registration: bool) -> Surveillance {
    let big = SurveillanceProfile {
        frame_width: 1920,
        frame_height: 1080,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    let s = surveillance_new_with_profile(test_model(), test_config(100.0), big).expect("session");
    attached(s, registration)
}

fn attached(mut s: Surveillance, registration: bool) -> Surveillance {
    surveillance_attach_radar(
        &mut s,
        &sites(),
        [7; 32],
        RadarFusionOptions { registration },
    )
    .expect("attach radar");
    s
}

/// Runs seconds 1 to `seconds`: each frame is offered the radar rows received by then and the
/// ADS-B reports of its second (`adsb` gives the aircraft carried by ADS-B, as address and
/// offsets), and returns the frames.
fn run(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    adsb: &[(u32, f64, f64)],
) -> Vec<SurveillanceFrame> {
    run_with_feeds(s, seconds, rows, adsb, false)
}

fn run_with_feeds(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    adsb: &[(u32, f64, f64)],
    live_feeds: bool,
) -> Vec<SurveillanceFrame> {
    let mut next = 0;
    let mut frames = Vec::new();
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        if live_feeds {
            for source in [
                SourceKind::Flight,
                SourceKind::Route,
                SourceKind::Weather,
                SourceKind::Adaptation,
            ] {
                let mut event = position(t, t, 0, u64::try_from(second).unwrap() * 100 + 90);
                event.source = source;
                event.identity = crate::input::Identity {
                    flight_gufi: 0,
                    aircraft_address: 0,
                };
                event.kind = EventKind::FeedState {
                    available: true,
                    reason: 0,
                };
                surveillance_event(s, &event).expect("feed state");
            }
        }
        for &(address, dlat, dlon) in adsb {
            let event = adsb_event(
                second,
                address,
                at(second as f64, dlat, dlon),
                (SPEED_MPS * 1000.0) as i32,
            );
            surveillance_event(s, &event).expect("position");
        }
        frames.push(surveillance_finish(s, None).expect("frame"));
    }
    frames
}

fn keys(frame: &SurveillanceFrame) -> Vec<u32> {
    frame.tracks.iter().map(|t| t.address).collect()
}

// REQ: OA-REG-098
#[test]
fn an_aircraft_seen_by_ads_b_and_two_radars_is_one_track_under_its_address() {
    let sites = sites();
    let rows = plots(&sites, 40, &[(0.0, 0.0, 1.0)], [None, None]);
    let mut s = radar_session(false);
    let frames = run(&mut s, 40, &rows, &[(ADDRESS, 0.0, 0.0)]);
    let last = frames.last().unwrap();
    assert_eq!(keys(last), [ADDRESS]);
    let radar = surveillance_radar(&s).unwrap();
    // Two radars, a plot every 5 s for 40 s, none of them late.
    assert!(radar.plots_in() >= 14, "{}", radar.plots_in());
    assert!(radar.counts().plots >= 14);
    assert_eq!(radar.stats().plots_late, 0);
}

/// The callsign the session has for the aircraft at each of `seconds`, from 1 s, in its evidence
/// and in the table the scope reads, which are to be one. `says` is what its report of a second
/// says: `None` for no report, `Some(None)` for one without a callsign. Two radars see it
/// throughout. The keys of the last frame are given too.
fn said_with_radar(
    seconds: i64,
    says: impl Fn(i64) -> Option<Option<&'static [u8; 8]>>,
) -> (Vec<Option<[u8; 8]>>, Vec<u32>) {
    let sites = sites();
    let rows = plots(&sites, seconds, &[(0.0, 0.0, 1.0)], [None, None]);
    let mut s = radar_session(false);
    let (mut next, mut said, mut last) = (0, Vec::new(), Vec::new());
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        if let Some(callsign) = says(second) {
            let place = at(second as f64, 0.0, 0.0);
            let mut event = adsb_event(second, ADDRESS, place, (SPEED_MPS * 1000.0) as i32);
            if let EventKind::Position { track_callsign, .. } = &mut event.kind {
                *track_callsign = callsign.copied();
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        let now = frame
            .tracks
            .iter()
            .find(|t| t.address == ADDRESS)
            .and_then(|t| current_callsign(&s, t));
        let scope = oa_scope_replay::rows::callsign_at(&s.scope_callsigns, ADDRESS, t);
        assert_eq!(scope.callsign != [0; 8], now.is_some(), "at {second} s");
        said.push(now);
        last = keys(&frame);
    }
    (said, last)
}

// Derivation: with radar the callsign of an aircraft is that of its newest report, as without. The
// report at 1 s begins the track and the next is the first applied, so it is known by 5 s. A plot
// says no callsign and takes none away: with no report after 20 s it is kept for the 60 s a track
// without one is, though the radars go on with the track.
// REQ: OA-REG-098
#[test]
fn a_callsign_is_read_with_radar_and_a_plot_takes_none_away() {
    let ual = Some(*b"UAL101\0\0");
    let (said, last) = said_with_radar(100, |s| (s <= 20).then_some(Some(b"UAL101\0\0")));
    for (second, now) in (1..).zip(&said).skip(4) {
        let right = if second <= 80 { ual } else { None };
        assert_eq!(*now, right, "at {second} s");
    }
    assert_eq!(last, [ADDRESS], "the radars have the track still");
}

// Derivation: a report without a callsign, or with another than the one held, leaves none; the
// other is held once the next report repeats it. The same as without radar.
// REQ: OA-REG-098
#[test]
fn with_radar_a_callsign_that_changes_is_held_when_it_is_repeated() {
    let (said, _) = said_with_radar(20, |second| {
        Some(match second {
            ..=9 => Some(b"UAL101\0\0"),
            10..=14 => Some(b"DAL202\0\0"),
            15 => None,
            _ => Some(b"DAL202\0\0"),
        })
    });
    let (ual, dal) = (Some(*b"UAL101\0\0"), Some(*b"DAL202\0\0"));
    assert_eq!(said[8..16], [ual, None, dal, dal, dal, dal, None, dal]);
}

/// A report of [`ADDRESS`] at `second`, `east_deg` east of its path, that says `callsign`.
fn calling(second: i64, east_deg: f64, callsign: Option<&[u8; 8]>) -> NormalizedEvent {
    let place = at(second as f64, 0.0, east_deg);
    let mut event = adsb_event(second, ADDRESS, place, (SPEED_MPS * 1000.0) as i32);
    if let EventKind::Position { track_callsign, .. } = &mut event.kind {
        *track_callsign = callsign.copied();
    }
    event
}

// Derivation: an aircraft that says UAL101 for 20 s, and from 21 s reports of the same address
// from 0.3 degree (25 km) east that say DAL202. The tracker refuses the first few as jumps and
// then restarts the filter there. In that frame what the old filter's aircraft was called is gone,
// as in a session without radar, whose tracker says when it restarted; from the next report on the
// track is called DAL202, with no frame in which the two are in conflict.
// REQ: OA-REG-098
#[test]
fn with_radar_a_restarted_filter_takes_the_callsign_with_it_at_once() {
    let mut s = radar_session(false);
    let mut restarted = None;
    for second in 1..=40 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        let event = if second <= 20 {
            calling(second, 0.0, Some(b"UAL101\0\0"))
        } else {
            calling(second, 0.3, Some(b"DAL202\0\0"))
        };
        surveillance_event(&mut s, &event).expect("position");
        surveillance_finish(&mut s, None).expect("frame");
        let held = s.track_callsigns.get(&ADDRESS).map(|h| h.callsign);
        if restarted.is_none() && tracker_stats(s.trk()).resyncs > 0 {
            restarted = Some(second);
            assert_eq!(held, None, "in the frame of the restart, at {second} s");
            assert!(is_unread(&s, ADDRESS), "at {second} s");
        }
        let right = match restarted {
            None if second >= 5 => Some(*b"UAL101\0\0"),
            Some(at) if second > at => Some(*b"DAL202\0\0"),
            _ => continue,
        };
        assert_eq!(held, right, "at {second} s");
    }
    assert!(restarted.is_some_and(|at| at > 21), "{restarted:?}");
}

// Derivation: the reports of one frame, a tenth of a second apart: the first from the aircraft that
// says UAL101, then `far` from 25 km away that say DAL202. While the tracker refuses those the track
// is UAL101. With the one that restarts the filter the newest report applied is still the first, and
// it was applied to the filter before: the track has no callsign and waits for its next report. With
// one more, that one is applied and gives DAL202.
// REQ: OA-REG-098
#[test]
fn with_radar_a_report_applied_before_the_restart_in_its_frame_is_not_read() {
    let mut restarted_last = 0;
    for far in 0..=8 {
        let mut s = radar_session(false);
        let give = |s: &mut Surveillance, tenth: i64, event: NormalizedEvent| {
            let mut event = event;
            event.source_ns = tenth * SECOND_NS / 10;
            // Received at the frame it is given in, which is the next whole second.
            event.receipt_ns = (tenth + 9) / 10 * SECOND_NS;
            event.input_receipt_ns = event.receipt_ns;
            event.sequence = u64::try_from(tenth).unwrap();
            surveillance_event(s, &event).expect("position");
        };
        for second in 1..=20 {
            surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
            give(
                &mut s,
                second * 10,
                calling(second, 0.0, Some(b"UAL101\0\0")),
            );
            surveillance_finish(&mut s, None).expect("frame");
        }
        surveillance_begin(&mut s, 21 * SECOND_NS).expect("begin");
        give(&mut s, 201, calling(20, 0.0, Some(b"UAL101\0\0")));
        for k in 0..far {
            give(&mut s, 202 + k, calling(20, 0.3, Some(b"DAL202\0\0")));
        }
        surveillance_finish(&mut s, None).expect("frame");
        let held = s.track_callsigns.get(&ADDRESS).map(|h| h.callsign);
        let restarted = tracker_stats(s.trk()).resyncs > 0;
        let newest = surveillance_radar(&s).unwrap().last_adsb_ns(ADDRESS);
        let first_is_newest = newest == Some(201 * SECOND_NS / 10);
        let right = match (restarted, first_is_newest) {
            (false, _) => Some(*b"UAL101\0\0"),
            (true, true) => None,
            (true, false) => Some(*b"DAL202\0\0"),
        };
        assert_eq!(held, right, "{far} from the other place");
        if held.is_none() {
            restarted_last += 1;
            assert!(is_unread(&s, ADDRESS), "{far} from the other place");
        }
    }
    assert!(restarted_last > 0, "no frame ended with the restart");
}

// Derivation: two reports in one second with room for one change in the fusion's record: one did not
// fit, and it could have been a restart. No callsign held stands after that frame, and the track
// waits for its next report, which gives it with the record whole again.
// REQ: OA-REG-098
#[test]
fn with_radar_no_callsign_stands_when_the_fusions_record_lost_a_change() {
    let mut s = radar_session(false);
    for second in 1..=12 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        let room = if second == 11 {
            1
        } else {
            crate::adsb_check::EVENT_ROOM
        };
        s.fusion.as_mut().expect("radar").enable_applied(room);
        let mut early = calling(second, 0.0, Some(b"UAL101\0\0"));
        early.source_ns -= SECOND_NS / 2;
        early.sequence -= 1;
        for event in [early, calling(second, 0.0, Some(b"UAL101\0\0"))] {
            surveillance_event(&mut s, &event).expect("position");
        }
        surveillance_finish(&mut s, None).expect("frame");
        let held = s.track_callsigns.get(&ADDRESS).map(|h| h.callsign);
        let scope =
            oa_scope_replay::rows::callsign_at(&s.scope_callsigns, ADDRESS, second * SECOND_NS);
        if second >= 5 {
            let right = (second != 11).then_some(*b"UAL101\0\0");
            assert_eq!(held, right, "at {second} s");
            assert_eq!(scope.callsign != [0; 8], held.is_some(), "at {second} s");
            assert_eq!(is_unread(&s, ADDRESS), held.is_none(), "at {second} s");
        }
    }
}

/// What the aircraft is called at the end, and whether that waits for its next report, when each
/// second brings two reports of its address and time: one on its path that says UAL101 and one
/// `east_deg` east of it that says `other`, with the code 7700 when `coded`.
fn told_twice(east_deg: f64, other: Option<&[u8; 8]>, coded: bool) -> (Option<[u8; 8]>, bool) {
    let mut s = radar_session(false);
    for second in 1..=20 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        let mut twin = calling(second, east_deg, other);
        twin.sequence += 1;
        if let (true, EventKind::Position { squawk, .. }) = (coded, &mut twin.kind) {
            *squawk = Some(0o7700);
        }
        for event in [calling(second, 0.0, Some(b"UAL101\0\0")), twin] {
            surveillance_event(&mut s, &event).expect("position");
        }
        surveillance_finish(&mut s, None).expect("frame");
    }
    let held = s.track_callsigns.get(&ADDRESS);
    let now = held.filter(|h| h.source_ns == 20 * SECOND_NS);
    (now.map(|h| h.callsign), is_unread(&s, ADDRESS))
}

// Derivation: of two reports of one address and time the tracker takes the one it is given first
// and ignores the other. The fusion gives the one with an emergency code first, else the one that
// came first. Only the one taken is read, whatever the other says and also when it says nothing.
// Where the two give one position too, which was taken is not known: neither is read, and the
// track waits for its next report.
// REQ: OA-REG-098
#[test]
fn with_radar_a_report_the_fusion_ignored_says_nothing_of_the_callsign() {
    let (ual, dal) = (Some(*b"UAL101\0\0"), Some(*b"DAL202\0\0"));
    let other = Some(b"DAL202\0\0");
    assert_eq!(told_twice(0.001, other, false), (ual, false));
    assert_eq!(told_twice(0.001, None, false), (ual, false));
    assert_eq!(told_twice(0.001, other, true), (dal, false));
    assert_eq!(
        told_twice(0.0, Some(b"UAL101\0\0"), false),
        (ual, false),
        "both say one thing"
    );
    assert_eq!(told_twice(0.0, other, false), (None, true));
}

// REQ: OA-REG-098
#[test]
fn a_radar_only_aircraft_is_one_track_under_a_radar_key_with_its_altitude_evidence() {
    let sites = sites();
    let rows = plots(&sites, 40, &[(0.0, 0.0, 1.0)], [None, None]);
    let mut s = radar_session(false);
    let frames = run(&mut s, 40, &rows, &[]);
    let last = frames.last().unwrap();
    let radar_keys: Vec<u32> = keys(last)
        .into_iter()
        .filter(|k| *k >= KEY_RADAR_BASE)
        .collect();
    assert_eq!(radar_keys.len(), 1, "{:?}", keys(last));
    // The altitude of the radar-keyed track is known to MSAW: evidence exists for its key, at the
    // Mode C altitude of the plots (FL100, 10,000 ft) within the altitude quantum.
    let evidence = s
        .baro_seen
        .get(&radar_keys[0])
        .expect("radar altitude evidence");
    assert!(
        (evidence.alt_ft() - 10_000).abs() <= 100,
        "{}",
        evidence.alt_ft()
    );
    assert!(
        evidence.source_ns() <= last.time_ns
            && last.time_ns - evidence.source_ns() < 10 * SECOND_NS
    );
}

// Two aircraft head-on at the same altitude, 4 minutes from each other's path at 400 m/s closing:
// the conflict alert raises for the pair whether the tracks are keyed by address (ADS-B and radar)
// or by radar key (radar alone).
// REQ: OA-REG-098
#[test]
fn a_conflict_is_alerted_alike_for_address_keyed_and_radar_keyed_tracks() {
    let sites = sites();
    // One flies east from 41.00 N, 0.2 degree west; the other west on the same line, 0.2 degree
    // east (speed factor -1 = the opposite way).
    let pair = [(0.0, -0.2, 1.0), (0.0, 0.2, -1.0)];
    let rows = plots(&sites, 60, &pair, [None, None]);
    let mut address_keyed = radar_session(false);
    let mut radar_keyed = radar_session(false);
    let a = run_pair(&mut address_keyed, &rows, true);
    let b = run_pair(&mut radar_keyed, &rows, false);
    assert!(
        a.iter().any(|f| !f.ca_open.is_empty()),
        "address keys: no alert"
    );
    assert!(
        b.iter().any(|f| !f.ca_open.is_empty()),
        "radar keys: no alert"
    );
    let open_b = b.iter().find(|f| !f.ca_open.is_empty()).unwrap();
    assert!(
        keys(open_b).iter().all(|k| *k >= KEY_RADAR_BASE),
        "{:?}",
        keys(open_b)
    );
    // The same pair of aircraft is alerted: two keys per alert in both runs.
    let open_a = a.iter().find(|f| !f.ca_open.is_empty()).unwrap();
    assert_eq!(open_a.ca_open.len(), open_b.ca_open.len());
    // Not delayed by the key: each alert opens in the frame its two tracks first both have a row,
    // under both keys. The radar-only tracks first have rows 9 s after the ADS-B ones (the radars'
    // plots at 1, 6 and 11 s against two ADS-B reports, 1 s apart): that is the
    // initiation delay of the tracks, which the alert adds nothing to.
    let second = |frames: &[SurveillanceFrame], pick: &dyn Fn(&SurveillanceFrame) -> bool| {
        frames.iter().position(pick).unwrap() as i64 + 1
    };
    let both = |f: &SurveillanceFrame| f.tracks.len() >= 2;
    let open = |f: &SurveillanceFrame| !f.ca_open.is_empty();
    let (rows_a, rows_b) = (second(&a, &both), second(&b, &both));
    assert_eq!((rows_a, rows_b), (2, 11));
    assert_eq!(second(&a, &open) - rows_a, 0);
    assert_eq!(second(&b, &open) - rows_b, 0);
}

fn run_pair(s: &mut Surveillance, rows: &[RadarRow], with_adsb: bool) -> Vec<SurveillanceFrame> {
    run_pair_with(s, rows, with_adsb, None, None)
}

/// [`run_pair`] with the flight table told to the frames as holding a plan for each address of
/// `plans` (`None`: not told), and the Mode A code `adsb_code` on the ADS-B reports.
fn run_pair_with(
    s: &mut Surveillance,
    rows: &[RadarRow],
    with_adsb: bool,
    plans: Option<&[u32]>,
    adsb_code: Option<u16>,
) -> Vec<SurveillanceFrame> {
    let mut next = 0;
    let mut frames = Vec::new();
    for second in 1..=60_i64 {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        if with_adsb {
            for (address, dlon, east) in [(0x111111_u32, -0.2, 1.0), (0x222222, 0.2, -1.0)] {
                let (lat, lon) = at(second as f64, 0.0, dlon);
                let lon = lon + (east - 1.0) * DEG_LON_PER_S * (second as f64 - 1.0);
                let mut event = adsb_event(
                    second,
                    address,
                    (lat, lon),
                    (east * SPEED_MPS * 1000.0) as i32,
                );
                if let EventKind::Position { squawk, .. } = &mut event.kind {
                    *squawk = adsb_code;
                }
                surveillance_event(s, &event).expect("position");
            }
        }
        frames.push(match plans {
            Some(held) => surveillance_finish_with_plans(s, &|address| held.contains(&address))
                .expect("frame"),
            None => surveillance_finish(s, None).expect("frame"),
        });
    }
    frames
}

// The terrain warning takes a radar-keyed track as it takes an address-keyed one. One aircraft
// flies level at 600 ft over the synthetic model's flat 500 ft terrain, once seen by ADS-B and
// the radars (address key) and once by the radars alone (radar key): both raise the alert, for
// the one track each.
// REQ: OA-REG-098
#[test]
fn the_terrain_warning_alerts_alike_for_an_address_keyed_and_a_radar_keyed_track() {
    let sites = sites();
    // FL6 in quarter flight levels.
    let rows = plots_at(&sites, 40, &[(0.0, 0.0, 1.0)], [None, None], 24);
    let low = |s: &mut Surveillance, with_adsb: bool| {
        surveillance_enable_msaw(
            s,
            crate::msaw_bridge::regional_msaw_synthetic(32).unwrap(),
            4,
        )
        .expect("terrain warning attaches");
        let mut next = 0;
        let mut open = Vec::new();
        for second in 1..=40_i64 {
            let t = second * SECOND_NS;
            surveillance_begin(s, t).expect("begin");
            let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
            surveillance_offer_radar(s, &rows[next..end]);
            next = end;
            if with_adsb {
                let mut event = adsb_event(
                    second,
                    ADDRESS,
                    at(second as f64, 0.0, 0.0),
                    (SPEED_MPS * 1000.0) as i32,
                );
                if let EventKind::Position { altitude_ft, .. } = &mut event.kind {
                    *altitude_ft = Some(600);
                }
                surveillance_event(s, &event).expect("position");
            }
            let frame = surveillance_finish(s, None).expect("frame");
            if let Some(msaw) = &frame.msaw {
                if !msaw.open.is_empty() {
                    open.push((keys(&frame), msaw.open.len(), second));
                }
            }
        }
        open
    };
    let mut address_keyed = radar_session(false);
    let mut radar_keyed = radar_session(false);
    let a = low(&mut address_keyed, true);
    let b = low(&mut radar_keyed, false);
    assert!(!a.is_empty(), "address key: no terrain alert");
    assert!(!b.is_empty(), "radar key: no terrain alert");
    assert_eq!(a.last().unwrap().0, [ADDRESS]);
    assert!(b.last().unwrap().0.iter().all(|k| *k >= KEY_RADAR_BASE));
    assert_eq!(a.last().unwrap().1, b.last().unwrap().1);
    // The same, for the terrain warning: it opens in the frame its track first has a row (the
    // radar-only one 9 s after the ADS-B one, as for the conflict alert).
    assert_eq!((a.first().unwrap().2, b.first().unwrap().2), (2, 11));
}

// The conflict alert and the terrain warning take a track by what its row says, not by its key:
// the same geometry, altitude and flags under an address key and under a radar key give the same
// alerts from the conflict alert itself.
// REQ: OA-REG-098
#[test]
fn the_conflict_alert_gives_the_same_alerts_for_an_address_key_and_a_radar_key() {
    let tracks = |a: u32, b: u32| {
        let track = |addr: u32, lon: f64, east: f32| CaTrack {
            lat_deg: 41.0,
            lon_deg: lon,
            addr,
            vel_east_mps: east,
            vel_north_mps: 0.0,
            r95_m: 30.0,
            alt_ft: 10_000.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: oa_ca::AIRBORNE,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
            tracker_rate_q4: 0,
            tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
        };
        [track(a, -87.1, 200.0), track(b, -86.9, -200.0)]
    };
    let alerts = |a: u32, b: u32| {
        let mut s = new_surveillance();
        let mut raised = Vec::new();
        for second in 1..=30_i64 {
            let time = second * SECOND_NS;
            let mut rows = tracks(a, b);
            for (i, row) in rows.iter_mut().enumerate() {
                let step = f64::from(second as i32 - 1);
                row.lon_deg += step * 200.0 / 84_016.0 * if i == 0 { 1.0 } else { -1.0 };
            }
            ca_cycle_with_inhibits(
                &mut s.ca,
                time,
                &rows,
                &mut s.alerts,
                &mut s.events,
                &mut s.states,
                &mut s.inhibits,
            );
            raised.push((ca_open(&s.ca).len(), s.events.items.len()));
        }
        raised
    };
    let with_address = alerts(0x111111, 0x222222);
    let with_radar_keys = alerts(KEY_RADAR_BASE + 1, KEY_RADAR_BASE + 2);
    assert!(with_address.iter().any(|(open, _)| *open > 0));
    assert_eq!(with_address, with_radar_keys);
}

// Two radars that report different discrete Mode A codes for one radar-only aircraft make a code
// conflict (OA-TRK-429), which the scope draws as `2AC?` on its block (OA-DSP-131).
// REQ: OA-REG-098, OA-DSP-144
#[test]
fn two_radars_with_different_codes_on_one_aircraft_draw_the_two_aircraft_tag() {
    let sites = sites();
    let rows = plots(&sites, 60, &[(0.0, 0.0, 1.0)], [Some(0o1234), Some(0o4321)]);
    let mut s = radar_session(false);
    let frames = run(&mut s, 60, &rows, &[]);
    let flagged = frames.iter().any(|f| {
        f.flags
            .iter()
            .any(|flag| flag & oa_track::O_CODE_CONFLICT != 0)
    });
    assert!(flagged, "no row carried the code-conflict flag");
    let shown = frames.iter().rev().find_map(|_| {
        let cols = targets_columns(&s.scope.set);
        cols.flags
            .iter()
            .any(|f| f & oa_display::core::traffic::T_TWO_AIRCRAFT != 0)
            .then_some(true)
    });
    assert_eq!(shown, Some(true), "the scope target is not flagged");
    let texts = rendered_texts(&s);
    assert!(texts.iter().any(|t| t.contains("2AC?")), "{texts:?}");
}

/// The plots of eight aircraft both radars see, 0.1 degrees of latitude apart, and from second
/// 60 the plots of the test aircraft by radar A and from second 80, when that aircraft has its
/// track, those of `second` (latitude and longitude offsets from it) by radar B.
fn joined_pair_rows(sites: &RadarSites, seconds: i64, second: (f64, f64)) -> Vec<RadarRow> {
    let others: Vec<(f64, f64, f64)> = [-0.4, -0.3, -0.2, -0.1, 0.1, 0.2, 0.3, 0.4]
        .iter()
        .map(|dlat| (*dlat, 0.0, 1.0))
        .collect();
    let mut rows = plots(sites, seconds, &others, [None, None]);
    let from = |r: &RadarRow, second: i64| r.receipt_ns >= second * SECOND_NS;
    let of = |site: usize| sites.rows()[site].sic;
    rows.extend(
        plots(sites, seconds, &[(0.0, 0.0, 1.0)], [None, None])
            .into_iter()
            .filter(|r| from(r, 60) && r.sic == of(0)),
    );
    rows.extend(
        plots(sites, seconds, &[(second.0, second.1, 1.0)], [None, None])
            .into_iter()
            .filter(|r| from(r, 80) && r.sic == of(1)),
    );
    rows.sort_by_key(|row| row.receipt_ns);
    rows
}

/// Two radars about 34 km either side of the test aircraft's start.
fn near_sites() -> RadarSites {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.80000\t-87.30000\t30.0\t5\t200\t0.000\t0.00000\n1\t1\tB\t41.20000\t-86.70000\t30.0\t5\t200\t0.000\t0.00000\n"
    );
    parse_sites(text.as_bytes()).expect("test site table")
}

/// The session run over [`joined_pair_rows`]: the tracks of the last frame, those of them with
/// the radars-split flag, the scope targets with the two-aircraft flag, and whether `2AC?` is
/// drawn.
fn joined_case(second: (f64, f64)) -> (usize, usize, usize, bool) {
    let sites = near_sites();
    let seconds = 200;
    let rows = joined_pair_rows(&sites, seconds, second);
    let mut s = new_surveillance();
    surveillance_attach_radar(
        &mut s,
        &sites,
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .expect("attach radar");
    let frames = run(&mut s, seconds, &rows, &[]);
    assert!(frames
        .iter()
        .all(|f| f.flags.iter().all(|x| x & oa_track::O_CODE_CONFLICT == 0)));
    let last = frames.last().unwrap();
    let split = last
        .flags
        .iter()
        .filter(|x| *x & oa_track::O_RADARS_SPLIT != 0)
        .count();
    let shown = targets_columns(&s.scope.set)
        .flags
        .iter()
        .filter(|f| *f & oa_display::core::traffic::T_TWO_AIRCRAFT != 0)
        .count();
    let drawn = rendered_texts(&s).iter().any(|t| t.contains("2AC?"));
    (last.tracks.len(), split, shown, drawn)
}

// Two aircraft at one level with no address and no code, each seen by one radar only and close
// enough that the tracker makes one track of them, are drawn `2AC?` in a live session through the
// radars-split flag (OA-TRK-431): the eight aircraft both radars see give the pair of radars its
// calibration (OA-TRK-477, OA-TRK-478), on which the two paths, 445 m apart, lie apart. One
// aircraft that both radars see is not flagged; nor are two 222 m apart, which is inside what the
// radars' floor allows one aircraft (the stated limit of OA-TRK-481).
// REQ: OA-DSP-201, OA-TRK-477
#[test]
fn two_aircraft_joined_into_one_track_draw_the_two_aircraft_tag() {
    // Nine tracks in each case: the eight others and one for the pair.
    assert_eq!(joined_case((0.004, 0.0)), (9, 1, 1, true));
    assert_eq!(joined_case((0.0, 0.0)), (9, 0, 0, false));
    assert_eq!(joined_case((0.002, 0.0)), (9, 0, 0, false));
}

fn notice(radar: usize, state: FeedState) -> FeedStatus {
    let mut name = [0u8; 8];
    name[0] = b'R';
    name[1] = b'0' + u8::try_from(radar).unwrap();
    FeedStatus { name, state }
}

/// The number in the banner's last line `+N MORE STATES NOT SHOWN`, or 0 without one.
fn more_states(texts: &[String]) -> u32 {
    texts
        .iter()
        .find_map(|t| {
            t.strip_prefix('+')?
                .strip_suffix(" MORE STATES NOT SHOWN - REPORT TO TECHNICIAN")?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

// The notices reach the scope's safety banner only with registration on, and join its lines in
// priority order (suspect before not converging, after the nets and the feeds that are down). The
// test frame's banner has room for the MSAW line only (MSAW is not attached here), so the two
// notices and the line the count displaces are counted in `+N MORE STATES NOT SHOWN`; that they are drawn when there is room is
// the scope replay's own test of its banner (`registration_notice`).
// REQ: OA-DSP-144
#[test]
fn registration_notices_reach_the_banner_only_with_registration_on() {
    let mut counts = Vec::new();
    for registration in [true, false] {
        let mut s = big_radar_session(registration);
        s.fusion.as_mut().unwrap().test_notices = vec![
            notice(2, FeedState::RegistrationNotConverging { events: 1 }),
            notice(3, FeedState::RegistrationSuspect { events: 2 }),
        ];
        let rows = plots(&sites(), 8, &[(0.0, 0.0, 1.0)], [None, None]);
        let frames = run_with_feeds(&mut s, 8, &rows, &[(ADDRESS, 0.0, 0.0)], true);
        let feeds = &frames.last().unwrap().feeds;
        assert_eq!(feeds.len(), if registration { 7 } else { 5 });
        if registration {
            assert!(matches!(
                feeds[5].state,
                FeedState::RegistrationSuspect { events: 2 }
            ));
            assert!(matches!(
                feeds[6].state,
                FeedState::RegistrationNotConverging { events: 1 }
            ));
        }
        counts.push(more_states(&rendered_texts(&s)));
    }
    // Off: the banner holds every line. On: the two notices (and the line the count itself
    // displaces) are counted as not shown.
    assert_eq!(counts, [3, 0]);
}

// Notices fill the lines the five feeds leave. With exactly as many as fit all are named; with
// more, the last line counts the radars left out, so none is dropped without a count. Suspect
// radars come first.
// REQ: OA-DSP-144
#[test]
fn notices_past_the_room_of_the_strip_end_in_a_count_of_the_radars_left_out() {
    let max = oa_display::core::safety::MAX_FEEDS;
    let room = max - 5;
    for n in [3usize, 4, 10] {
        let mut s = radar_session(true);
        s.fusion.as_mut().unwrap().test_notices = (0..n)
            .map(|r| {
                notice(
                    r,
                    if r % 2 == 1 {
                        FeedState::RegistrationSuspect { events: 1 }
                    } else {
                        FeedState::RegistrationNotConverging { events: 1 }
                    },
                )
            })
            .collect();
        let rows = plots(&sites(), 8, &[(0.0, 0.0, 1.0)], [None, None]);
        let frames = run(&mut s, 8, &rows, &[]);
        let feeds = &frames.last().unwrap().feeds;
        if n <= room {
            assert_eq!(feeds.len(), 5 + n);
            assert!(feeds[5..]
                .iter()
                .all(|f| !matches!(f.state, FeedState::RegistrationMore { .. })));
        } else {
            assert_eq!(feeds.len(), max);
            // The lines before the count are the strongest notices, suspect first.
            assert!(feeds[5..max - 1]
                .iter()
                .all(|f| matches!(f.state, FeedState::RegistrationSuspect { .. })));
            assert_eq!(
                feeds[max - 1].state,
                FeedState::RegistrationMore {
                    radars: (n - (room - 1)) as u64
                }
            );
        }
    }
}

// An ADS-B report the fusion's full queue refuses is counted as rejected and its aircraft as not
// shown, by the fusion's own counters, and is not taken as the newest measurement seen. The queue
// holds `NETWORK_PENDING_MAX` reports; it is filled with emergency-code reports, which it keeps
// before any other, and 64 more reports of other codes, 0.5 s later, are refused. A queue that
// takes a report in place of an older one has taken it, so the same 64 reports with no emergency
// code in the queue are all accepted.
// REQ: OA-REG-098
#[test]
fn an_ads_b_report_a_full_queue_refuses_is_counted_as_rejected() {
    let capacity = oa_track::fusion_params::NETWORK_PENDING_MAX;
    let offer = |emergency: bool| {
        let mut s = radar_session(false);
        surveillance_begin(&mut s, 2 * SECOND_NS).expect("begin");
        for i in 0..capacity + 64 {
            let late = i >= capacity;
            let address = 0x100000 + u32::try_from(i).unwrap();
            // Received at the cutoff (2 s); sourced at 1 s, and at 1.5 s for the late ones.
            let mut event = adsb_event(2, address, at(1.0, 0.0, 0.0), 0);
            event.source_ns = if late { 3 * SECOND_NS / 2 } else { SECOND_NS };
            event.sequence = u64::try_from(i).unwrap() + 1;
            if let EventKind::Position { squawk, .. } = &mut event.kind {
                *squawk = Some(if late || !emergency { 0o1200 } else { 0o7700 });
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let stats = *surveillance_radar(&s).unwrap().stats();
        let frame = surveillance_finish(&mut s, None).expect("frame");
        (stats, frame)
    };
    let (stats, frame) = offer(true);
    assert_eq!(stats.pending_overflow, 64);
    assert_eq!(stats.pending_protected_refused, 64);
    assert_eq!(frame.measurement_rejections, 64);
    // The newest measurement seen is the last one queued, not a refused one 0.5 s later.
    assert_eq!(frame.track_measurement_seen_ns, Some(SECOND_NS));
    // The 64 aircraft are counted as not shown, which the frame's own count does not cover.
    assert!(frame.track_loss.tracks_not_shown >= 64);
    let (stats, frame) = offer(false);
    assert_eq!(stats.pending_overflow, 64);
    assert_eq!(stats.pending_protected_refused + stats.pending_refused, 0);
    assert_eq!(stats.pending_displaced, 64);
    assert_eq!(frame.measurement_rejections, 0);
    assert_eq!(
        frame.track_measurement_seen_ns,
        Some(SECOND_NS + SECOND_NS / 2)
    );
}

// The start-time memory check lists the fusion with the bytes it reserves and writes the pages of
// the tables reserved by capacity alone; a session without radar lists no fusion table.
// REQ: OA-REG-098
#[test]
fn the_memory_guard_lists_and_prefaults_the_fusion() {
    let mut plain = new_surveillance();
    let before = crate::memory_guard::prefault_all(&mut plain);
    assert!(before.tables.iter().all(|(name, _)| *name != "fusion"));
    let mut s = radar_session(false);
    let owned = surveillance_radar(&s).unwrap().owned_bytes();
    let report = crate::memory_guard::prefault_all(&mut s);
    let (_, table) = report
        .tables
        .iter()
        .find(|(name, _)| *name == "fusion")
        .expect("the fusion is a table");
    assert_eq!(table.reserved_bytes as u64, owned);
    assert!(table.spare_bytes > 0 && table.pages > 0 && table.writes > 0);
    assert!(table.pages * 4096 >= table.spare_bytes);
    assert!(report.reserved_bytes > before.reserved_bytes);
    // Written once: the capacities are untouched, so a second pass writes the same pages.
    assert_eq!(
        crate::memory_guard::prefault_all(&mut s)
            .tables
            .iter()
            .find(|(n, _)| *n == "fusion"),
        Some(&("fusion", *table))
    );
}

// The count of radars the notice line leaves out is shown to 999,999 and a `+` after it beyond.
// REQ: OA-DSP-144
#[test]
fn the_count_of_radars_left_out_is_capped_at_999999_with_a_plus() {
    let line = |radars: u64| {
        let mut b = oa_display::core::text::text_new();
        oa_display::core::safety::feed_line(
            &mut b,
            &FeedStatus {
                name: *b"REG\0\0\0\0\0",
                state: FeedState::RegistrationMore { radars },
            },
        );
        oa_display::core::text::text_str(&b).to_owned()
    };
    assert_eq!(line(1), "REG NOTICES +1 MORE RADARS - REPORT TO TECHNICIAN");
    assert_eq!(
        line(999_999),
        "REG NOTICES +999999 MORE RADARS - REPORT TO TECHNICIAN"
    );
    assert_eq!(
        line(1_000_000),
        "REG NOTICES +999999+ MORE RADARS - REPORT TO TECHNICIAN"
    );
    assert_eq!(
        line(u64::MAX),
        "REG NOTICES +999999+ MORE RADARS - REPORT TO TECHNICIAN"
    );
}

// A session with no radar is the session it was: no fusion, no extra feeds, and the tracker is
// the one the profile sized.
// REQ: OA-REG-098
#[test]
fn a_session_with_no_radar_has_no_fusion_and_no_extra_feed() {
    let mut s = new_surveillance();
    assert!(surveillance_radar(&s).is_none());
    surveillance_offer_radar(&mut s, &[]);
    let frames = run(&mut s, 3, &[], &[(ADDRESS, 0.0, 0.0)]);
    assert_eq!(frames.last().unwrap().feeds.len(), 5);
}

// REQ: OA-REG-098
#[test]
fn radar_attaches_once_and_before_the_first_frame() {
    let mut s = radar_session(false);
    let again = surveillance_attach_radar(
        &mut s,
        &sites(),
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    );
    assert!(again.unwrap_err().contains("already attached"));
    let mut late = new_surveillance();
    surveillance_begin(&mut late, SECOND_NS).unwrap();
    surveillance_finish(&mut late, None).unwrap();
    let refused = surveillance_attach_radar(
        &mut late,
        &sites(),
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    );
    assert!(refused.unwrap_err().contains("before the first frame"));
}

// A session with radar has no transaction checkpoint, and says so.
// REQ: OA-REG-098
#[test]
fn a_session_with_radar_refuses_a_checkpoint() {
    let s = radar_session(false);
    assert!(checkpoint_clone(&s)
        .err()
        .is_some_and(|e| e.contains("radar fusion")));
}

// The same inputs give the same frames, byte for byte: two runs agree on every frame digest.
// REQ: OA-REG-098
#[test]
fn the_same_radar_and_ads_b_inputs_give_the_same_frames() {
    let sites = sites();
    let rows = plots(&sites, 30, &[(0.0, 0.0, 1.0)], [None, None]);
    let digests = |_: ()| {
        let mut s = radar_session(true);
        run(&mut s, 30, &rows, &[(ADDRESS, 0.0, 0.0)])
            .iter()
            .map(|f| f.frame_sha256)
            .collect::<Vec<_>>()
    };
    let (a, b) = (digests(()), digests(()));
    assert_eq!(a, b);
    assert!(a.windows(2).any(|w| w[0] != w[1]), "frames never changed");
}

/// A table of `n` sites on a grid over the conterminous US, 150 km range at 12 s.
fn grid_sites(n: usize) -> RadarSites {
    let mut text = format!("{SITES_HEADER}\n");
    for i in 0..n {
        let (sac, sic) = (
            u8::try_from(i / 256).unwrap() + 1,
            u8::try_from(i % 256).unwrap(),
        );
        let lat = 26.0 + (i % 24) as f64 * 1.0;
        let lon = -122.0 + (i / 24) as f64 * 1.15;
        text.push_str(&format!(
            "{sac}\t{sic}\t\t{lat:.5}\t{lon:.5}\t30.0\t12\t150\t0.000\t0.00000\n"
        ));
    }
    parse_sites(text.as_bytes()).expect("grid table")
}

/// The limit on what the fusion reserves for 543 sites with registration off: 80 MiB, in the
/// binary units of the other memory limits (`memory_limit_kib`), approved by Connor Avila on
/// 8 Dec 2026 (the measured 67.3 MB and about 20% headroom). Registration on has no limit yet.
const FUSION_543_OFF_LIMIT_BYTES: u64 = 80 * 1024 * 1024;

/// Whether `reserved` bytes are within `limit`; the refusal names both.
fn check_reserved_limit(reserved: u64, limit: u64) -> Result<(), String> {
    if reserved > limit {
        return Err(format!(
            "the fusion reserves {reserved} bytes, over the {limit} byte limit (OA-REG-098)"
        ));
    }
    Ok(())
}

// REQ: OA-REG-098
#[test]
fn the_reserved_limit_check_fails_over_the_limit_and_passes_at_and_under_it() {
    let limit = FUSION_543_OFF_LIMIT_BYTES;
    assert_eq!(limit, 83_886_080);
    assert_eq!(check_reserved_limit(limit - 1, limit), Ok(()));
    assert_eq!(check_reserved_limit(limit, limit), Ok(()));
    assert_eq!(
        check_reserved_limit(limit + 1, limit),
        Err(
            "the fusion reserves 83886081 bytes, over the 83886080 byte limit (OA-REG-098)"
                .to_owned()
        )
    );
    // The measured figure of the design row is inside it with headroom.
    assert_eq!(check_reserved_limit(67_334_861, limit), Ok(()));
}

// The radar memory row (OA-REG-098): the fusion over the 543 sites of the synthetic CONUS grid
// reserves its tables once, at attach, and the bytes it reports are the row. The figures are printed (`--nocapture`) and bounded here with room, so the row cannot
// grow unseen; the measured values are in docs/design/FUSION_IN_SESSION.md.
// REQ: OA-REG-098
#[test]
fn the_543_site_fusion_reserves_a_bounded_amount_once() {
    // Registration off reserves no registration history; on reserves it for every site.
    let measure = |sites: usize, registration: bool| {
        let mut s = new_surveillance();
        surveillance_attach_radar(
            &mut s,
            &grid_sites(sites),
            [7; 32],
            RadarFusionOptions { registration },
        )
        .expect("543 sites attach");
        let reserved = surveillance_radar(&s).unwrap().owned_bytes();
        eprintln!(
            "radar memory row: {sites} sites, registration {registration}: reserve {reserved} bytes"
        );
        reserved
    };
    let off = measure(543, false);
    let on = measure(543, true);
    // Exact, so that a change of the reservation is seen: the figures of the design row. Each is 8
    // bytes more than before the ADS-B position check (OA-TRK-452): the pointer of the fusion's
    // record of what it applied, which the record's own table (reported with the check) is not
    // part of.
    // With late reports used (OA-TRK-088) it is 1,098,920 bytes more: mostly the table that knows an
    // exact copy of a plot, then the per-source counters of what was lost.
    // Each is 8 bytes more for the pointer of the fusion's record of what the tracker applied, which
    // the 3 NM mode reads (OA-CA-090).
    // With the radar pairs' learned offsets (OA-TRK-478) each is 65,608 bytes more: their table.
    // And 525,152 bytes more for a plot sent twice (OA-TRK-088): 4 bytes for each of the 131,072
    // plots remembered, the track that took it, 792 for the addresses a repeat offered, and 72
    // bytes of counters and table headers.
    assert_eq!(off, 69_026_125);
    assert_eq!(
        check_reserved_limit(off, FUSION_543_OFF_LIMIT_BYTES),
        Ok(())
    );
    assert_eq!(on, 433_726_645);
    assert!(measure(2, false) < measure(2, true));
    // 544 is the network profile's limit and attaches; one site more is refused by name.
    measure(544, false);
    let mut t = new_surveillance();
    let refused = surveillance_attach_radar(
        &mut t,
        &grid_sites(545),
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    );
    assert_eq!(
        refused,
        Err("radar fusion: the site table has 545 sites, more than the 544 the network profile takes"
            .to_owned())
    );
}

// A radar-only aircraft that ADS-B then names is the same aircraft: the alert it is in goes on,
// from its own first cycle, under the address (OA-REG-100).

/// The Mode A code of the key-change probes, on the radar rows and on the ADS-B reports.
const PROBE_CODE: u16 = 0o1234;

/// An ADS-B report of the aircraft `index` of the head-on pair (0 flies east from the west, 1
/// west from the east) at `second`, with the probes' code and the altitude `altitude_ft`.
fn pair_report(second: i64, address: u32, index: usize, altitude_ft: i32) -> NormalizedEvent {
    let (dlon, east) = [(-0.2, 1.0), (0.2, -1.0)][index];
    let (lat, lon) = at(second as f64, 0.0, dlon);
    let lon = lon + (east - 1.0) * DEG_LON_PER_S * (second as f64 - 1.0);
    let mut event = adsb_event(
        second,
        address,
        (lat, lon),
        (east * SPEED_MPS * 1000.0) as i32,
    );
    if let EventKind::Position {
        squawk,
        altitude_ft: altitude,
        ..
    } = &mut event.kind
    {
        *squawk = Some(PROBE_CODE);
        *altitude = Some(altitude_ft);
    }
    event
}

/// Runs the head-on pair for `seconds` as radar-only aircraft, with ADS-B for the aircraft
/// `index` from second `from` at `altitude_ft`, and returns the frames.
fn key_change_pair(
    s: &mut Surveillance,
    seconds: i64,
    index: usize,
    from: i64,
    altitude_ft: i32,
) -> Vec<SurveillanceFrame> {
    key_change_pair_with(s, seconds, index, from, altitude_ft, &mut |_, _| {})
}

/// [`key_change_pair`] with `between` called after each frame, with the session and the frame's
/// second.
fn key_change_pair_with(
    s: &mut Surveillance,
    seconds: i64,
    index: usize,
    from: i64,
    altitude_ft: i32,
    between: &mut dyn FnMut(&mut Surveillance, i64),
) -> Vec<SurveillanceFrame> {
    let sites = sites();
    let pair = [(0.0, -0.2, 1.0), (0.0, 0.2, -1.0)];
    let rows = plots(&sites, seconds, &pair, [Some(PROBE_CODE), Some(PROBE_CODE)]);
    let mut next = 0;
    let mut frames = Vec::new();
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        if second >= from {
            let event = pair_report(second, 0x111111, index, altitude_ft);
            surveillance_event(s, &event).expect("position");
        }
        frames.push(surveillance_finish(s, None).expect("frame"));
        between(s, second);
    }
    frames
}

// REQ: OA-REG-100
#[test]
fn an_alert_goes_on_under_the_address_a_radar_only_aircraft_takes() {
    for index in [0, 1] {
        let mut s = radar_session(false);
        let frames = key_change_pair(&mut s, 75, index, 62, 10_000);
        let first = frames
            .iter()
            .position(|f| !f.ca_open.is_empty())
            .expect("the pair alerts");
        let start_ns = frames[first].ca_open[0].start_ns;
        assert_eq!(first + 1, 11, "the radar-only pair alerts from 11 s");
        let taken = frames
            .iter()
            .position(|f| keys(f).contains(&0x111111))
            .expect("the address is adopted");
        assert_eq!(taken + 1, 62, "aircraft {index}");
        // From its first cycle to the last of the run: one frame without the alert would be a
        // controller who saw it go; two alerts in a frame would be a pair shown twice.
        for (i, frame) in frames.iter().enumerate().skip(first) {
            let second = i + 1;
            assert_eq!(frame.ca_open.len(), 1, "{second} s, aircraft {index}");
            assert_eq!(frame.ca_open[0].start_ns, start_ns, "{second} s");
            assert_eq!(frame.track_loss.tracks_dropped, 0, "{second} s");
            assert_eq!(frame.track_loss.alerting_track_dropped, 0, "{second} s");
        }
        let alert = frames[taken].ca_open[0];
        assert_eq!(
            alert.addr_a, 0x111111,
            "the address is below every radar key"
        );
        assert!(alert.addr_b >= KEY_RADAR_BASE);
    }
}

// REQ: OA-REG-100
#[test]
fn a_terrain_alert_goes_on_under_the_address_a_radar_only_aircraft_takes() {
    let sites = sites();
    let rows = plots_at(
        &sites,
        40,
        &[(0.0, 0.0, 1.0)],
        [Some(PROBE_CODE), Some(PROBE_CODE)],
        24,
    );
    let mut s = radar_session(false);
    surveillance_enable_msaw(
        &mut s,
        crate::msaw_bridge::regional_msaw_synthetic(32).unwrap(),
        4,
    )
    .expect("terrain warning attaches");
    let mut next = 0;
    let mut open = Vec::new();
    for second in 1..=40_i64 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        if second >= 25 {
            let mut event = adsb_event(
                second,
                ADDRESS,
                at(second as f64, 0.0, 0.0),
                (SPEED_MPS * 1000.0) as i32,
            );
            if let EventKind::Position {
                altitude_ft,
                squawk,
                ..
            } = &mut event.kind
            {
                *altitude_ft = Some(600);
                *squawk = Some(PROBE_CODE);
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        let msaw = frame.msaw.as_ref().expect("terrain warning");
        open.push((
            keys(&frame),
            msaw.open
                .iter()
                .map(|a| (a.addr, a.start_ns))
                .collect::<Vec<_>>(),
            frame.track_loss.tracks_dropped,
            frame.track_loss.alerting_track_dropped,
        ));
    }
    let first = open.iter().position(|o| !o.1.is_empty()).expect("alerts");
    assert_eq!(first + 1, 11);
    let start_ns = open[first].1[0].1;
    let taken = open.iter().position(|o| o.0.contains(&ADDRESS)).unwrap();
    assert_eq!(taken + 1, 25);
    for (i, (_, alerts, dropped, alerting)) in open.iter().enumerate().skip(first) {
        assert_eq!(alerts.len(), 1, "{} s", i + 1);
        assert_eq!(alerts[0].1, start_ns, "{} s", i + 1);
        assert_eq!((*dropped, *alerting), (0, 0), "{} s", i + 1);
    }
    assert_eq!(open[taken].1[0].0, ADDRESS);
}

use oa_track::fusion::{AdoptRecord, ADOPT_RETIRED, ADOPT_TAKEN};

fn adopt_record(kind: u8, old: u32, new: u32) -> AdoptRecord {
    AdoptRecord {
        t_ns: 7 * SECOND_NS,
        kind,
        radar_key: old,
        addr: new,
        radar: 0,
        first_ns: 0,
        confirm_ns: 0,
    }
}

// REQ: OA-REG-100
#[test]
fn every_key_change_is_written_to_the_audit_record_with_the_alerts_it_carried() {
    for index in [0, 1] {
        let mut s = radar_session(false);
        let mut seen = Vec::new();
        let frames = key_change_pair_with(&mut s, 70, index, 62, 10_000, &mut |s, second| {
            seen.push((second, surveillance_key_renames(s).to_vec()));
        });
        let start_ns = frames[10].ca_open[0].start_ns;
        for (second, renames) in &seen {
            assert_eq!(renames.len(), usize::from(*second == 62), "{second} s");
        }
        let (log, unlogged) = surveillance_key_rename_log(&s);
        assert_eq!(unlogged, 0);
        assert_eq!(log.len(), 1);
        let r = log[0];
        assert_eq!(
            (r.kind, r.new, r.frame_ns),
            (ADOPT_TAKEN, 0x111111, 62 * SECOND_NS)
        );
        assert!(r.old >= KEY_RADAR_BASE);
        assert_eq!((r.ca_alerts, r.ca_joined, r.ca_self_pairs), (1, 0, 0));
        assert_eq!(r.ca_start_ns, start_ns);
        assert_eq!(
            (r.msaw_alerts, r.msaw_joined, r.controls, r.controls_removed),
            (0, 0, 0, 0)
        );
        assert_eq!(r.msaw_start_ns, i64::MIN);
        assert!(r.decided_ns <= 62 * SECOND_NS && r.decided_ns > 61 * SECOND_NS);
        // The fusion's record is read and emptied every frame, so it cannot fill.
        assert!(surveillance_radar(&s).unwrap().adoptions().is_empty());
        // The evidence of the frame carries the change, and only that frame's.
        assert!(surveillance_key_rename_evidence(&s).is_none());
    }
}

// REQ: OA-REG-100
#[test]
fn the_key_change_is_in_the_evidence_of_its_frame_and_the_same_inputs_give_the_same_record() {
    let mut digests = Vec::new();
    let mut logs = Vec::new();
    for _ in 0..2 {
        let mut s = radar_session(false);
        let mut found = Vec::new();
        key_change_pair_with(&mut s, 65, 0, 62, 10_000, &mut |s, second| {
            found.push((second, surveillance_key_rename_evidence(s)));
        });
        digests.push(found);
        logs.push(surveillance_key_rename_log(&s).0.to_vec());
    }
    assert_eq!(digests[0], digests[1]);
    assert_eq!(logs[0], logs[1]);
    for (second, digest) in &digests[0] {
        assert_eq!(digest.is_some(), *second == 62, "{second} s");
    }
    // Another key change gives another digest.
    let mut other = radar_session(false);
    let mut found = None;
    key_change_pair_with(&mut other, 62, 1, 62, 10_000, &mut |s, second| {
        if second == 62 {
            found = surveillance_key_rename_evidence(s);
        }
    });
    assert!(found.is_some());
    assert_ne!(found, digests[0][61].1);
}

// REQ: OA-REG-100
#[test]
fn a_terrain_alert_key_change_is_in_the_audit_record() {
    let sites = sites();
    let rows = plots_at(
        &sites,
        30,
        &[(0.0, 0.0, 1.0)],
        [Some(PROBE_CODE), Some(PROBE_CODE)],
        24,
    );
    let mut s = radar_session(false);
    surveillance_enable_msaw(
        &mut s,
        crate::msaw_bridge::regional_msaw_synthetic(32).unwrap(),
        4,
    )
    .expect("terrain warning attaches");
    let mut next = 0;
    let mut start = None;
    for second in 1..=30_i64 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        if second >= 25 {
            let mut event = adsb_event(
                second,
                ADDRESS,
                at(second as f64, 0.0, 0.0),
                (SPEED_MPS * 1000.0) as i32,
            );
            if let EventKind::Position {
                altitude_ft,
                squawk,
                ..
            } = &mut event.kind
            {
                *altitude_ft = Some(600);
                *squawk = Some(PROBE_CODE);
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        let open = &frame.msaw.as_ref().unwrap().open;
        if start.is_none() {
            start = open.first().map(|a| a.start_ns);
        }
    }
    let (log, _) = surveillance_key_rename_log(&s);
    assert_eq!(log.len(), 1);
    let r = log[0];
    assert_eq!((r.old >= KEY_RADAR_BASE, r.new), (true, ADDRESS));
    assert_eq!((r.msaw_alerts, r.msaw_joined), (1, 0));
    assert_eq!(Some(r.msaw_start_ns), start);
    assert_eq!((r.ca_alerts, r.ca_start_ns), (0, i64::MIN));
    // The terrain alert is listed with its key before and after (the second of a pair is zero).
    assert_eq!(
        r.alerts.listed(),
        [AlertChange {
            kind: ALERT_MSAW_CARRIED,
            addr_a_before: r.old,
            addr_b_before: 0,
            addr_a_after: ADDRESS,
            addr_b_after: 0,
            start_before_ns: start.unwrap(),
            start_after_ns: start.unwrap(),
        }]
    );
}

// REQ: OA-REG-100
#[test]
fn a_suppression_of_the_pair_goes_with_the_key_and_keeps_the_alert_suppressed() {
    use oa_safety::inhibit::{
        pair_suppress_create, pair_suppressions, AlertControlText, InhibitConfig,
        PairSuppressRequest,
    };
    let mut s = radar_session(false);
    let mut before = None;
    let frames = key_change_pair_with(&mut s, 70, 1, 62, 10_000, &mut |s, second| {
        if second == 40 {
            let alert = oa_ca::ca_open(&s.ca)[0];
            let cfg = InhibitConfig {
                max_alert_suppression_ns: Some(3_600 * SECOND_NS),
                ..oa_safety::inhibit::inhibit_config_none()
            };
            pair_suppress_create(
                &mut s.inhibits,
                &cfg,
                &PairSuppressRequest {
                    addr_a: alert.addr_a,
                    addr_b: alert.addr_b,
                    alert_start_ns: alert.start_ns,
                    start_ns: 40 * SECOND_NS,
                    end_ns: 3_000 * SECOND_NS,
                    text: AlertControlText {
                        reason: "COORDINATED",
                        author: "SUP A",
                    },
                },
                40 * SECOND_NS,
            )
            .expect("suppression");
            before = Some((alert.addr_a, alert.addr_b));
        }
    });
    let (a, b) = before.unwrap();
    // The suppressed alert is not presented: every frame from the next on has no open alert and
    // one receipt that the pair was suppressed, for the one alert, before and after the change.
    let start_ns = frames[40].ca_suppressed[0].alert_start_ns;
    for (i, frame) in frames.iter().enumerate().skip(40) {
        let second = i + 1;
        assert!(frame.ca_open.is_empty(), "{second} s");
        assert_eq!(frame.ca_suppressed.len(), 1, "{second} s");
        let receipt = frame.ca_suppressed[0];
        assert_eq!(receipt.alert_start_ns, start_ns, "{second} s");
        let pair = (receipt.addr_a, receipt.addr_b);
        if second < 62 {
            assert_eq!(pair, (a, b), "{second} s");
        } else {
            // The renamed key is the larger of the pair, and the address is below every radar key.
            assert_eq!(pair, (0x111111, a), "{second} s");
        }
    }
    let control = pair_suppressions(&s.inhibits)[0];
    assert_eq!((control.addr_a, control.addr_b), (0x111111, a));
    assert_eq!(control.alert_start_ns, start_ns);
    assert_eq!(surveillance_key_rename_log(&s).0[0].controls, 1);
}

// REQ: OA-REG-100
#[test]
fn the_state_kept_by_key_goes_with_the_key_and_the_new_keys_own_stands() {
    use super::super::{AltConformSlot, FirstReport, GroundCausality, TrackCallsignEvidence};
    let (old, new) = (KEY_RADAR_BASE + 3, 0x222222);
    let callsign = |n: u8| TrackCallsignEvidence {
        callsign: [n; 8],
        source_ns: 5,
    };
    let slot = |n: i64| AltConformSlot {
        source_ns: n,
        ..AltConformSlot::default()
    };
    let first = |n: i32| FirstReport {
        lat_e7: n,
        lon_e7: n,
        source_ns: 1,
    };
    let ground = |n: i64| {
        let mut g = GroundCausality::default();
        g.latest.source_ns = n;
        g
    };
    // The new key has none: the old key's entries move.
    let mut s = radar_session(false);
    s.baro_seen.insert(old, baro_evidence(5, 100));
    s.track_callsigns.insert(old, callsign(1));
    s.alt_conform.insert(old, slot(1));
    s.alt_raised.insert(old, 9);
    s.first_reports.insert(old, first(1));
    s.ground_transitions.insert(old, ground(1));
    s.outage_tracks = Some(vec![old, 4]);
    super::super::key_rename::rename_key(&mut s, &adopt_record(ADOPT_TAKEN, old, new), SECOND_NS);
    assert_eq!(s.baro_seen.keys().copied().collect::<Vec<_>>(), [new]);
    assert_eq!(s.baro_seen[&new], baro_evidence(5, 100));
    assert_eq!(s.track_callsigns.keys().copied().collect::<Vec<_>>(), [new]);
    assert_eq!(s.track_callsigns[&new], callsign(1));
    assert_eq!(s.alt_conform.keys().copied().collect::<Vec<_>>(), [new]);
    assert_eq!(
        s.alt_raised
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect::<Vec<_>>(),
        [(new, 9)]
    );
    assert_eq!(s.first_reports.keys().copied().collect::<Vec<_>>(), [new]);
    assert_eq!(
        s.ground_transitions.keys().copied().collect::<Vec<_>>(),
        [new]
    );
    assert_eq!(s.ground_transitions[&new].latest.source_ns, 1);
    assert_eq!(s.outage_tracks, Some(vec![new, 4]));
    // The new key has its own: they stand, and the old key has none.
    let mut s = radar_session(false);
    for key in [old, new] {
        let n = if key == old { 1 } else { 2 };
        s.track_callsigns.insert(key, callsign(n));
        s.alt_conform.insert(key, slot(i64::from(n)));
        s.first_reports.insert(key, first(i32::from(n)));
        s.ground_transitions.insert(key, ground(i64::from(n)));
    }
    super::super::key_rename::rename_key(&mut s, &adopt_record(ADOPT_RETIRED, old, new), SECOND_NS);
    assert_eq!(s.track_callsigns.len(), 1);
    assert_eq!(s.track_callsigns[&new], callsign(2));
    assert_eq!(s.alt_conform.len(), 1);
    assert_eq!(s.alt_conform[&new].source_ns, 2);
    assert_eq!(s.first_reports.len(), 1);
    assert_eq!(s.first_reports[&new], first(2));
    assert_eq!(s.ground_transitions.len(), 1);
    assert_eq!(s.ground_transitions[&new].latest.source_ns, 2);
    assert_eq!(surveillance_key_rename_log(&s).0[0].kind, ADOPT_RETIRED);
}

// REQ: OA-REG-100
#[test]
fn the_newer_altitude_evidence_and_the_earlier_raised_frame_stand() {
    let (old, new) = (KEY_RADAR_BASE + 3, 0x222222);
    for (old_ns, new_ns, expect) in [(9, 5, 9), (5, 9, 9), (7, 7, 7)] {
        let mut s = radar_session(false);
        s.baro_seen.insert(old, baro_evidence(old_ns, 1));
        s.baro_seen.insert(new, baro_evidence(new_ns, 2));
        super::super::key_rename::rename_key(
            &mut s,
            &adopt_record(ADOPT_TAKEN, old, new),
            SECOND_NS,
        );
        assert_eq!(s.baro_seen.len(), 1);
        let kept = s.baro_seen[&new];
        assert_eq!(kept.source_ns(), expect);
        // The newer evidence's altitude; on a tie the new key's own.
        assert_eq!(kept.alt_ft(), if old_ns > new_ns { 1 } else { 2 });
    }
    for (old_frame, new_frame, expect) in [(3_u64, 8, 3), (8, 3, 3), (5, 5, 5)] {
        let mut s = radar_session(false);
        s.alt_raised.insert(old, old_frame);
        s.alt_raised.insert(new, new_frame);
        super::super::key_rename::rename_key(
            &mut s,
            &adopt_record(ADOPT_TAKEN, old, new),
            SECOND_NS,
        );
        assert_eq!(
            s.alt_raised
                .iter()
                .map(|(k, v)| (*k, *v))
                .collect::<Vec<_>>(),
            [(new, expect)]
        );
    }
}

// REQ: OA-REG-100
#[test]
fn a_session_with_no_radar_applies_no_key_change_and_adds_nothing_to_its_evidence() {
    let mut s = new_surveillance();
    for second in 1..=3_i64 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        surveillance_finish(&mut s, None).expect("frame");
    }
    assert!(surveillance_key_renames(&s).is_empty());
    assert_eq!(surveillance_key_rename_log(&s), (&[][..], 0));
    assert!(surveillance_key_rename_evidence(&s).is_none());
    // A frame with radar and no key change adds nothing either.
    let mut s = radar_session(false);
    let frames = run(&mut s, 5, &[], &[]);
    assert_eq!(frames.len(), 5);
    assert!(surveillance_key_rename_evidence(&s).is_none());
}

/// The run of the retirement test: the head-on pair as radar-only aircraft, ADS-B for the first
/// from 30 s whose altitude is 600 ft above the radar's until 45 s, 90 s in all. `between` is
/// called after each frame.
fn retire_run(
    between: &mut dyn FnMut(&mut Surveillance, i64),
) -> (Surveillance, Vec<SurveillanceFrame>) {
    let mut s = radar_session(false);
    let sites = sites();
    let pair = [(0.0, -0.2, 1.0), (0.0, 0.2, -1.0)];
    let rows = plots(&sites, 90, &pair, [Some(PROBE_CODE), Some(PROBE_CODE)]);
    let mut next = 0;
    let mut frames = Vec::new();
    for second in 1..=90_i64 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).unwrap();
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        if second >= 30 {
            let altitude = if second < 45 { 10_600 } else { 10_000 };
            surveillance_event(&mut s, &pair_report(second, 0x111111, 0, altitude)).unwrap();
        }
        frames.push(surveillance_finish(&mut s, None).unwrap());
        between(&mut s, second);
    }
    (s, frames)
}

// An aircraft the radar tracked alone is later also tracked by its ADS-B reports under its
// address, one whose altitude differs from the radar's for the first 15 s, so the address is not
// taken (a difference above 300 ft stops it): the aircraft is two tracks, both in alerts with the
// other aircraft and with each other. When the altitudes agree the fusion ends the radar track
// into the address track (`ADOPT_RETIRED`). The alert of the pair goes on under the address from
// its own first cycle, the alert of the two tracks of one aircraft ends, the alert the address
// track had of its own is joined with it, and the end of the radar track is no alerting track
// dropped (OA-REG-100).
// REQ: OA-REG-100
#[test]
fn a_radar_track_that_ends_into_its_address_track_gives_it_its_alert() {
    let (s, frames) = retire_run(&mut |_, _| {});
    let (radar_a, radar_b) = (KEY_RADAR_BASE + 1, KEY_RADAR_BASE + 2);
    let pairs = |f: &SurveillanceFrame| -> Vec<(u32, u32, i64)> {
        f.ca_open
            .iter()
            .map(|a| (a.addr_a, a.addr_b, a.start_ns / SECOND_NS))
            .collect()
    };
    // Two tracks of one aircraft, three alerts, from 49 s; the original pair's from 11 s.
    assert_eq!(keys(&frames[59]), [0x111111, radar_a, radar_b]);
    assert_eq!(
        pairs(&frames[59]),
        [
            (0x111111, radar_a, 49),
            (0x111111, radar_b, 49),
            (radar_a, radar_b, 11)
        ]
    );
    // From 61 s the radar track has ended into the address track and there is one alert, the
    // original one, under the address and from its own start.
    assert_eq!(keys(&frames[60]), [0x111111, radar_b]);
    for (i, frame) in frames.iter().enumerate().skip(10) {
        let second = i + 1;
        if second >= 61 {
            assert_eq!(pairs(frame), [(0x111111, radar_b, 11)], "{second} s");
        }
        // The aircraft pair is in an alert from its first cycle to the last of the run.
        assert!(
            frame
                .ca_open
                .iter()
                .any(|a| a.start_ns == 11 * SECOND_NS
                    && (a.addr_a == radar_b || a.addr_b == radar_b)),
            "{second} s"
        );
        // Only the end of the radar track at 61 s is a drop, and that one is no alerting track.
        assert_eq!(
            frame.track_loss.tracks_dropped,
            u32::from(second == 61),
            "{second} s"
        );
        assert_eq!(frame.track_loss.alerting_track_dropped, 0, "{second} s");
    }
    let (log, unlogged) = surveillance_key_rename_log(&s);
    assert_eq!(unlogged, 0);
    assert_eq!(log.len(), 1);
    let r = log[0];
    assert_eq!((r.kind, r.old, r.new), (ADOPT_RETIRED, radar_a, 0x111111));
    assert_eq!(r.frame_ns, 61 * SECOND_NS);
    // The alerts that named the radar key: the original pair's and the one with its address
    // track; one of them joined the address track's alert with the other aircraft, and the one
    // between the two tracks of the aircraft ended.
    assert_eq!((r.ca_alerts, r.ca_joined, r.ca_self_pairs), (2, 1, 1));
    assert_eq!(r.ca_start_ns, 11 * SECOND_NS);
    assert_eq!((r.msaw_alerts, r.controls), (0, 0));
}

// The suppression of the alert the address track had of its own (from 49 s) goes with the alert
// that stands when the radar track ends into it (from 11 s), so the one alert is still suppressed.
// REQ: OA-REG-100
#[test]
fn the_suppression_of_a_joined_alert_follows_the_alert_that_stands() {
    use oa_safety::inhibit::{
        pair_suppress_create, pair_suppressions, AlertControlText, InhibitConfig,
        PairSuppressRequest,
    };
    let radar_b = KEY_RADAR_BASE + 2;
    let (s, frames) = retire_run(&mut |s, second| {
        if second == 55 {
            let cfg = InhibitConfig {
                max_alert_suppression_ns: Some(3_600 * SECOND_NS),
                ..oa_safety::inhibit::inhibit_config_none()
            };
            pair_suppress_create(
                &mut s.inhibits,
                &cfg,
                &PairSuppressRequest {
                    addr_a: 0x111111,
                    addr_b: radar_b,
                    alert_start_ns: 49 * SECOND_NS,
                    start_ns: 55 * SECOND_NS,
                    end_ns: 3_000 * SECOND_NS,
                    text: AlertControlText {
                        reason: "COORDINATED",
                        author: "SUP A",
                    },
                },
                55 * SECOND_NS,
            )
            .expect("suppression");
        }
    });
    // Before the change the control hides only the alert of its own start.
    assert_eq!(frames[59].ca_open.len(), 2);
    assert_eq!(frames[59].ca_suppressed.len(), 1);
    assert_eq!(frames[59].ca_suppressed[0].alert_start_ns, 49 * SECOND_NS);
    // To 85 s: the aircraft have passed each other by then and the alert is kept to its end.
    for (i, frame) in frames.iter().enumerate().skip(60).take(25) {
        let second = i + 1;
        assert!(frame.ca_open.is_empty(), "{second} s");
        assert_eq!(frame.ca_suppressed.len(), 1, "{second} s");
        let receipt = frame.ca_suppressed[0];
        assert_eq!(
            (receipt.addr_a, receipt.addr_b, receipt.alert_start_ns),
            (0x111111, radar_b, 11 * SECOND_NS),
            "{second} s"
        );
    }
    let control = pair_suppressions(&s.inhibits)[0];
    assert_eq!(control.alert_start_ns, 11 * SECOND_NS);
    assert_eq!(surveillance_key_rename_log(&s).0[0].ca_joined, 1);
}

use super::super::key_rename::{
    rename_records, AlertChange, ALERT_CA_CARRIED, ALERT_CA_ENDED, ALERT_CA_JOINED,
    ALERT_MSAW_CARRIED, KEY_RENAME_ALERTS_MAX, KEY_RENAME_LOG_MAX,
};
use oa_safety::inhibit::{
    pair_suppress_create, pair_suppressions, AlertControlText, ControlChange, InhibitConfig,
    PairSuppressRequest, CONTROL_PAIR_CARRIED, CONTROL_PAIR_ON_JOINED_ALERT, CONTROL_PAIR_REMOVED,
};

/// A level, stationary track at 10,000 ft on the 88 W meridian at `lat_deg`.
fn still(addr: u32, lat_deg: f64) -> oa_ca::CaTrack {
    oa_ca::CaTrack {
        lat_deg,
        lon_deg: -88.0,
        addr,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 0.0,
        alt_ft: 10_000.0,
        vrate_fpm: 0.0,
        flags: 0,
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

/// One conflict alert cycle at `second` on the given tracks (address and latitude), the tracks
/// 111 m apart or more, so each pair is in conflict.
fn seed_cycle(s: &mut Surveillance, second: i64, tracks: &[(u32, f64)]) {
    let mut rows: Vec<oa_ca::CaTrack> = tracks.iter().map(|&(a, lat)| still(a, lat)).collect();
    rows.sort_by_key(|t| t.addr);
    oa_ca::ca_cycle_with_inhibits(
        &mut s.ca,
        second * SECOND_NS,
        &rows,
        &mut s.alerts,
        &mut s.events,
        &mut s.states,
        &mut s.inhibits,
    );
}

fn open_pairs(s: &Surveillance) -> Vec<(u32, u32, i64)> {
    oa_ca::ca_open(&s.ca)
        .iter()
        .map(|a| (a.addr_a, a.addr_b, a.start_ns / SECOND_NS))
        .collect()
}

fn change(kind: u8, before: (u32, u32, i64), after: (u32, u32, i64)) -> AlertChange {
    AlertChange {
        kind,
        addr_a_before: before.0,
        addr_b_before: before.1,
        addr_a_after: after.0,
        addr_b_after: after.1,
        start_before_ns: before.2 * SECOND_NS,
        start_after_ns: if after.2 == i64::MIN {
            i64::MIN
        } else {
            after.2 * SECOND_NS
        },
    }
}

// Radar A becomes the address X, and in the same frame a second radar key B of the same aircraft
// also resolves to X. One alert per pair afterwards, from its own first cycle: the pairs (P, A)
// and (P, B) are one (P, X); (A, B) became (X, B), between X and the key that is also X, and ended.
// REQ: OA-REG-100
#[test]
fn two_radar_keys_that_resolve_to_one_address_in_a_frame_leave_one_alert_per_pair() {
    let (p, x) = (0x100100u32, 0x200200u32);
    let (a, b) = (KEY_RADAR_BASE + 1, KEY_RADAR_BASE + 2);
    for order in [[(a, x), (b, x)], [(b, x), (a, x)]] {
        let mut s = radar_session(false);
        seed_cycle(&mut s, 1, &[(p, 45.0), (a, 45.001)]);
        seed_cycle(&mut s, 2, &[(p, 45.0), (a, 45.001)]);
        seed_cycle(&mut s, 3, &[(p, 45.0), (a, 45.001), (b, 45.002)]);
        assert_eq!(open_pairs(&s), [(p, a, 1), (p, b, 3), (a, b, 3)]);
        let records: Vec<AdoptRecord> = order
            .iter()
            .map(|&(old, new)| adopt_record(ADOPT_TAKEN, old, new))
            .collect();
        rename_records(&mut s, &records, 4 * SECOND_NS);
        // One alert of the pair, the earlier start of the two.
        assert_eq!(open_pairs(&s), [(p, x, 1)], "{order:?}");
        // The alert between the two keys ended into the alert log, once.
        assert_eq!(s.alerts.items.len(), 1);
        let ended = s.alerts.items[0];
        assert_eq!(
            ended.flags & oa_ca::AF_SAME_AIRCRAFT,
            oa_ca::AF_SAME_AIRCRAFT
        );
        assert_eq!(ended.start_ns, 3 * SECOND_NS);
        let (log, unlogged) = surveillance_key_rename_log(&s);
        assert_eq!((log.len(), unlogged), (2, 0));
        let joined: u32 = log.iter().map(|r| r.ca_joined).sum();
        let self_pairs: u32 = log.iter().map(|r| r.ca_self_pairs).sum();
        assert_eq!((joined, self_pairs), (1, 1), "{order:?}");
        // The next cycle goes on with the one alert; no second one opens.
        seed_cycle(&mut s, 4, &[(p, 45.0), (x, 45.001)]);
        assert_eq!(open_pairs(&s), [(p, x, 1)]);
        assert_eq!(oa_ca::ca_open(&s.ca)[0].end_ns, 4 * SECOND_NS);
    }
}

// The chain itself, in the list of the record: first A takes X, then B.
// REQ: OA-REG-100
#[test]
fn the_record_of_a_chain_lists_each_alert_carried_joined_and_ended() {
    let (p, x) = (0x100100u32, 0x200200u32);
    let (a, b) = (KEY_RADAR_BASE + 1, KEY_RADAR_BASE + 2);
    let mut s = radar_session(false);
    seed_cycle(&mut s, 1, &[(p, 45.0), (a, 45.001)]);
    seed_cycle(&mut s, 3, &[(p, 45.0), (a, 45.001), (b, 45.002)]);
    let records = [
        adopt_record(ADOPT_TAKEN, a, x),
        adopt_record(ADOPT_TAKEN, b, x),
    ];
    rename_records(&mut s, &records, 4 * SECOND_NS);
    let (log, _) = surveillance_key_rename_log(&s);
    assert_eq!(
        log[0].alerts.listed(),
        [
            change(ALERT_CA_CARRIED, (p, a, 1), (p, x, 1)),
            change(ALERT_CA_CARRIED, (a, b, 3), (x, b, 3)),
        ]
    );
    assert_eq!(
        log[1].alerts.listed(),
        [
            change(ALERT_CA_JOINED, (p, b, 3), (p, x, 1)),
            change(ALERT_CA_ENDED, (x, b, 3), (0, 0, i64::MIN)),
        ]
    );
    assert_eq!(log[0].alerts.unlisted + log[1].alerts.unlisted, 0);
    assert_eq!(
        (log[1].ca_alerts, log[1].ca_joined, log[1].ca_self_pairs),
        (2, 1, 1)
    );
}

// The record lists eight alerts and counts the rest.
// REQ: OA-REG-100
#[test]
fn the_record_lists_eight_alerts_and_counts_the_rest() {
    assert_eq!(KEY_RENAME_ALERTS_MAX, 8);
    for (partners, listed, unlisted) in [(8usize, 8u8, 0u32), (9, 8, 1), (11, 8, 3)] {
        let mut s = radar_session(false);
        let old = KEY_RADAR_BASE + 1;
        let mut tracks = vec![(old, 45.0)];
        for n in 0..partners {
            tracks.push((0x100000 + n as u32, 45.001 + n as f64 * 0.001));
        }
        seed_cycle(&mut s, 1, &tracks);
        assert_eq!(
            oa_ca::ca_open(&s.ca).len(),
            partners + partners * (partners - 1) / 2
        );
        let before = oa_ca::ca_open(&s.ca)
            .iter()
            .filter(|a| a.addr_a == old || a.addr_b == old)
            .count();
        assert_eq!(before, partners);
        rename_records(
            &mut s,
            &[adopt_record(ADOPT_TAKEN, old, 0x300000)],
            2 * SECOND_NS,
        );
        let r = surveillance_key_rename_log(&s).0[0];
        assert_eq!(r.ca_alerts as usize, partners);
        assert_eq!(
            (r.alerts.len, r.alerts.unlisted),
            (listed, unlisted),
            "{partners}"
        );
        assert!(r.alerts.listed().iter().all(|c| c.kind == ALERT_CA_CARRIED));
    }
}

// The three controls of a retirement: the control between the two keys is ended, counted and
// listed; the control of the alert that joins another is carried and kept, the control of the
// alert it joins (a later start) is moved to the start of the one that stands; each listed with
// its id and both alert starts.
// REQ: OA-REG-100
#[test]
fn the_controls_a_retirement_touches_are_listed_and_the_one_between_the_keys_is_ended() {
    let radar_a = KEY_RADAR_BASE + 1;
    let radar_b = KEY_RADAR_BASE + 2;
    let mut ids = Vec::new();
    let mut ledger_enabled = false;
    let (s, frames) = retire_run(&mut |s, second| {
        if second == 1 && !ledger_enabled {
            surveillance_enable_ca_onsets(s).expect("ledger");
            ledger_enabled = true;
        }
        if second == 55 {
            let cfg = InhibitConfig {
                max_alert_suppression_ns: Some(3_600 * SECOND_NS),
                ..oa_safety::inhibit::inhibit_config_none()
            };
            for (a, b, start) in [
                (0x111111, radar_a, 49),
                (radar_a, radar_b, 11),
                (0x111111, radar_b, 49),
            ] {
                let id = pair_suppress_create(
                    &mut s.inhibits,
                    &cfg,
                    &PairSuppressRequest {
                        addr_a: a,
                        addr_b: b,
                        alert_start_ns: start * SECOND_NS,
                        start_ns: 55 * SECOND_NS,
                        end_ns: 3_000 * SECOND_NS,
                        text: AlertControlText {
                            reason: "COORDINATED",
                            author: "SUP A",
                        },
                    },
                    55 * SECOND_NS,
                )
                .expect("suppression");
                ids.push(id);
            }
        }
    });
    let (log, unlogged) = surveillance_key_rename_log(&s);
    assert_eq!((log.len(), unlogged), (1, 0));
    let r = log[0];
    // The alerts: the one between the two tracks of the aircraft ended; the original pair's joined
    // the address track's alert with the other aircraft (the earlier start stands).
    assert_eq!(
        r.alerts.listed(),
        [
            change(ALERT_CA_ENDED, (0x111111, radar_a, 49), (0, 0, i64::MIN)),
            change(
                ALERT_CA_JOINED,
                (radar_a, radar_b, 11),
                (0x111111, radar_b, 11)
            ),
        ]
    );
    // One control carried (the original pair's), one ended (between the keys).
    assert_eq!((r.controls, r.controls_removed), (1, 1));
    let at = |id: u32, kind: u8, from: i64, to: i64| ControlChange {
        id,
        kind,
        alert_start_from_ns: from * SECOND_NS,
        alert_start_to_ns: to * SECOND_NS,
    };
    assert_eq!(
        r.control_changes.listed(),
        [
            at(ids[0], CONTROL_PAIR_REMOVED, 49, 49),
            at(ids[1], CONTROL_PAIR_CARRIED, 11, 11),
            at(ids[2], CONTROL_PAIR_ON_JOINED_ALERT, 49, 11),
        ]
    );
    // The control between the keys: its window was cut at the frame of the change (61 s), so the
    // housekeeping of that frame took it out of the table and into the record of ended controls;
    // the other two name the pair that stands (0x111111, radar_b) from 11 s.
    let controls = pair_suppressions(&s.inhibits);
    assert_eq!(controls.len(), 2);
    for control in controls {
        assert_eq!(
            (control.addr_a, control.addr_b, control.alert_start_ns),
            (0x111111, radar_b, 11 * SECOND_NS)
        );
    }
    let ended: Vec<_> = s
        .ended_controls
        .items()
        .iter()
        .filter(|c| c.id == ids[0])
        .collect();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].end_ns, 61 * SECOND_NS);
    // Before the change the pair between the keys was suppressed; after it nothing is hidden by
    // that control, and the one alert that stands is suppressed by the other two.
    assert!(frames[59]
        .ca_suppressed
        .iter()
        .any(|r| (r.addr_a, r.addr_b) == (0x111111, radar_a)));
    for (i, frame) in frames.iter().enumerate().skip(60).take(20) {
        assert!(
            frame
                .ca_suppressed
                .iter()
                .all(|r| (r.addr_a, r.addr_b) == (0x111111, radar_b)),
            "{} s",
            i + 1
        );
    }
}

// The alert between the two keys of one aircraft is a normal close: in the closed log of the frame
// of the change with the reason, and in the onset ledger as a record of its own kind; nowhere else
// and never twice.
// REQ: OA-REG-100
#[test]
fn an_alert_between_the_two_keys_closes_into_the_frame_log_and_the_onset_ledger() {
    let radar_a = KEY_RADAR_BASE + 1;
    let mut ledger_enabled = false;
    let (mut s, frames) = retire_run(&mut |s, second| {
        if second == 1 && !ledger_enabled {
            surveillance_enable_ca_onsets(s).expect("ledger");
            ledger_enabled = true;
        }
    });
    for (i, frame) in frames.iter().enumerate() {
        let same: Vec<_> = frame
            .ca_closed
            .iter()
            .filter(|a| a.flags & oa_ca::AF_SAME_AIRCRAFT != 0)
            .collect();
        assert_eq!(same.len(), usize::from(i + 1 == 61), "{} s", i + 1);
        if let Some(alert) = same.first() {
            assert_eq!((alert.addr_a, alert.addr_b), (0x111111, radar_a));
            assert_eq!(alert.start_ns, 49 * SECOND_NS);
            assert_eq!(alert.end_ns, 60 * SECOND_NS, "its last cycle in conflict");
        }
    }
    let report = surveillance_take_ca_onsets(&mut s).expect("ledger report");
    let ended: Vec<_> = report.records.iter().filter(|r| r.same_aircraft).collect();
    assert_eq!(ended.len(), 1);
    assert_eq!((ended[0].addr_a, ended[0].addr_b), (0x111111, radar_a));
    assert_eq!(ended[0].start_ns, 49 * SECOND_NS);
    assert!(!ended[0].open_at_end);
    // Not counted as a closed alert the ledger never held; the other records are as before.
    assert_eq!(report.overflow_closed, 0);
    assert!(report.tsv().contains("\tclosed_same_aircraft\t"));
    // The joined alert is one record from its own start, still open at the end of the run.
    let standing: Vec<_> = report
        .records
        .iter()
        .filter(|r| (r.addr_a, r.addr_b) == (0x111111, KEY_RADAR_BASE + 2))
        .collect();
    assert!(standing.iter().any(|r| r.start_ns == 11 * SECOND_NS));
    assert!(!standing
        .iter()
        .any(|r| r.start_ns == 49 * SECOND_NS && !r.same_aircraft && r.open_at_end));
}

// More key changes than the fusion's record holds (ADOPT_LOG_MAX, 32) in one frame: the fusion
// refuses the taking that does not fit and the track keeps its radar key until the record is
// emptied (OA-TRK-443), so the session never sees more than 32; but it applies every change it is
// given, in order, none lost, and none of them counted unlogged while the record has room.
// REQ: OA-REG-100
#[test]
fn every_key_change_given_in_one_frame_is_applied_in_order_and_none_is_lost() {
    use super::super::TrackCallsignEvidence;
    let count = 40usize;
    let mut s = radar_session(false);
    let records: Vec<AdoptRecord> = (0..count)
        .map(|n| adopt_record(ADOPT_TAKEN, KEY_RADAR_BASE + n as u32, 0x400000 + n as u32))
        .collect();
    for record in &records {
        s.track_callsigns.insert(
            record.radar_key,
            TrackCallsignEvidence {
                callsign: [record.addr as u8; 8],
                source_ns: 5,
            },
        );
    }
    rename_records(&mut s, &records, 9 * SECOND_NS);
    let (log, unlogged) = surveillance_key_rename_log(&s);
    assert_eq!((log.len(), unlogged), (count, 0));
    assert_eq!(surveillance_key_renames(&s).len(), count);
    for (n, record) in log.iter().enumerate() {
        assert_eq!(
            (record.old, record.new),
            (KEY_RADAR_BASE + n as u32, 0x400000 + n as u32)
        );
    }
    assert_eq!(s.track_callsigns.len(), count);
    assert!(s.track_callsigns.keys().all(|k| *k < KEY_RADAR_BASE));
    for n in 0..count as u32 {
        assert_eq!(
            s.track_callsigns[&(0x400000 + n)].callsign[0],
            (0x400000 + n) as u8
        );
    }
}

// The record holds 1,024 changes: a change past it is applied and counted, the digest of the
// frame counts them and is the same for the same changes.
// REQ: OA-REG-100
#[test]
fn a_full_record_counts_the_overflow_and_still_applies_every_change() {
    use super::super::TrackCallsignEvidence;
    assert_eq!(KEY_RENAME_LOG_MAX, 1024);
    let mut digests = Vec::new();
    for extra in [0usize, 1, 6, 6] {
        let count = KEY_RENAME_LOG_MAX + extra;
        let mut s = radar_session(false);
        let records: Vec<AdoptRecord> = (0..count)
            .map(|n| adopt_record(ADOPT_TAKEN, KEY_RADAR_BASE + n as u32, 0x400000 + n as u32))
            .collect();
        let last = *records.last().unwrap();
        s.track_callsigns.insert(
            last.radar_key,
            TrackCallsignEvidence {
                callsign: [7; 8],
                source_ns: 5,
            },
        );
        rename_records(&mut s, &records, 9 * SECOND_NS);
        let (log, unlogged) = surveillance_key_rename_log(&s);
        assert_eq!(log.len(), KEY_RENAME_LOG_MAX, "+{extra}");
        assert_eq!(unlogged, extra as u64, "+{extra}");
        // The change past the record was applied all the same.
        assert!(s.track_callsigns.contains_key(&last.addr), "+{extra}");
        assert!(!s.track_callsigns.contains_key(&last.radar_key), "+{extra}");
        digests.push(surveillance_key_rename_evidence(&s).expect("a frame with changes"));
    }
    // The count of what did not fit is in the digest; the same changes give the same digest.
    assert_ne!(digests[0], digests[1]);
    assert_ne!(digests[1], digests[2]);
    assert_eq!(digests[2], digests[3]);
}

/// Runs seconds `from` to `to` with one ADS-B aircraft and the raw picture's decision made each
/// frame, as the runtime makes it; returns which frames were the raw picture and the last frame.
fn run_deciding(s: &mut Surveillance, from: i64, to: i64) -> (Vec<bool>, SurveillanceFrame) {
    let mut raw = Vec::new();
    let mut last = None;
    for second in from..=to {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let event = adsb_event(
            second,
            ADDRESS,
            at(second as f64, 0.0, 0.0),
            (SPEED_MPS * 1000.0) as i32,
        );
        surveillance_event(s, &event).expect("position");
        let is_raw = surveillance_evaluate_tracking(s, t, true);
        raw.push(is_raw);
        let reason = is_raw.then_some(ProductUnavailableReason::TrackingFailed);
        last = Some(surveillance_finish_with_visibility(s, None, !is_raw, reason).expect("frame"));
    }
    (raw, last.expect("at least one frame"))
}

// The fusion queues a report and applies it when its time bucket completes, so its counters do
// not move at the offer: the raw picture must read the fusion's own answer (queued is taken), or
// every report would count as refused and the scope would step down within a few reports. Thirty
// frames of a normal feed never trip it; the aircraft stays one tracked target under its address.
// REQ: OA-REG-098
// REQ: OA-DSP-146
#[test]
fn a_normal_feed_through_the_fusion_never_steps_the_scope_down_to_the_raw_picture() {
    let mut s = radar_session(false);
    let (raw, last) = run_deciding(&mut s, 1, 30);
    assert_eq!(raw, vec![false; 30]);
    assert_eq!(keys(&last), [ADDRESS]);
    assert!(!surveillance_raw_fallback(&s).is_active());
}

// The drill under the fusion: every report is refused to the fusion. With one aircraft a frame
// the refused count never reaches its minimum in a frame, so the picture steps down on the stale
// clock: exactly when reports have arrived for the stale limit with none taken (first refused at
// 11 s, so at 11 s + the limit and not a frame before). A refused report never moves the time of
// the newest accepted measurement. Ending the drill brings the tracks back.
// REQ: OA-REG-098
// REQ: OA-DSP-146
#[test]
fn the_tracker_failure_drill_under_the_fusion_steps_down_and_feeds_no_track_clock() {
    use crate::raw_fallback::{RawFallbackCause, STALE_LIMIT_NS};
    let mut s = radar_session(false);
    let (raw, before) = run_deciding(&mut s, 1, 10);
    assert_eq!(raw, vec![false; 10]);
    let seen = before.track_measurement_seen_ns;
    assert_eq!(seen, Some(10 * SECOND_NS));
    surveillance_inject_tracker_failure(&mut s, true);
    let limit_s = STALE_LIMIT_NS / SECOND_NS;
    assert_eq!(limit_s * SECOND_NS, STALE_LIMIT_NS);
    let (raw, during) = run_deciding(&mut s, 11, 11 + limit_s);
    let mut expected = vec![false; usize::try_from(limit_s).unwrap()];
    expected.push(true);
    assert_eq!(raw, expected);
    let change = surveillance_raw_fallback(&s).log().last().copied().unwrap();
    assert_eq!(change.cause, RawFallbackCause::OutputStale);
    assert_eq!(during.track_measurement_seen_ns, seen);
    surveillance_inject_tracker_failure(&mut s, false);
    let (raw, _) = run_deciding(&mut s, 12 + limit_s, 60);
    assert_eq!(raw.last(), Some(&false), "{raw:?}");
}

// ---- The partial failure of the fusion (OA-DSP-146) ----

/// `n` aircraft 0.02 degree of latitude apart, all flying east.
fn fleet(n: u32) -> Vec<(f64, f64, f64)> {
    (0..n).map(|k| (f64::from(k) * 0.02, 0.0, 1.0)).collect()
}

fn fleet_addresses(n: u32) -> Vec<(u32, f64, f64)> {
    fleet(n)
        .iter()
        .enumerate()
        .map(|(k, &(dlat, dlon, _))| (0xABC100 + u32::try_from(k).unwrap(), dlat, dlon))
        .collect()
}

/// Runs `seconds` of the aircraft through the fused session, the raw picture deciding every
/// frame; `drill` gives the fusion drill's rate for each second (0 for none). With `adsb` false the
/// aircraft are seen by radar alone. Returns, per second, whether the frame was the raw picture,
/// with its digest.
fn fused_run(
    s: &mut Surveillance,
    seconds: i64,
    (aircraft, adsb): (u32, bool),
    drill: &dyn Fn(i64) -> u32,
) -> Vec<(bool, [u8; 32])> {
    let sites = sites();
    let rows = plots(&sites, seconds, &fleet(aircraft), [None, None]);
    let carriers = if adsb {
        fleet_addresses(aircraft)
    } else {
        Vec::new()
    };
    let mut next = 0;
    let mut frames = Vec::new();
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_inject_fusion_drill(s, drill(second));
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        for &(address, dlat, dlon) in &carriers {
            let event = adsb_event(
                second,
                address,
                at(second as f64, dlat, dlon),
                (SPEED_MPS * 1000.0) as i32,
            );
            surveillance_event(s, &event).expect("position");
        }
        let raw = surveillance_evaluate_tracking(s, t, true);
        let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
        let frame = surveillance_finish_with_visibility(s, None, !raw, reason).expect("frame");
        frames.push((raw, frame.frame_sha256));
    }
    frames
}

// In normal running every report the fusion takes in, ADS-B and plot, ends in a counted
// disposition: none is unexplained in any frame, the picture is never entered, and the ledger
// counted reports of both kinds.
// REQ: OA-DSP-146
#[test]
fn a_fused_session_in_normal_running_leaves_no_report_unexplained() {
    let mut s = radar_session(false);
    let frames = fused_run(&mut s, 60, (12, true), &|_| 0);
    assert!(frames.iter().all(|(raw, _)| !raw));
    let c = surveillance_raw_fallback(&s).counts();
    assert_eq!(
        (c.unexplained, c.max_frame_unexplained, c.enters),
        (0, 0, 0)
    );
    assert!(c.fused_offered_adsb >= 12 * 55, "{c:?}");
    assert!(c.fused_offered_plots > 100, "{c:?}");
    assert_eq!(
        (c.fused_unexplained_adsb, c.fused_unexplained_plots),
        (0, 0)
    );
    assert_eq!(c.fused_drill_dropped, 0);
    let radar = surveillance_radar(&s).unwrap();
    let total = radar.ledger_total();
    assert_eq!((total.adsb_unexplained, total.plots_unexplained), (0, 0));
}

// A drill rate of 0 is the run without the drill, frame for frame.
// REQ: OA-DSP-146
#[test]
fn the_fusion_drill_off_changes_no_frame() {
    let mut plain = radar_session(false);
    let mut off = radar_session(false);
    let a = fused_run(&mut plain, 40, (12, true), &|_| 0);
    let b = fused_run(&mut off, 40, (12, true), &|s| if s == 0 { 3 } else { 0 });
    assert_eq!(a, b);
}

// The fusion silently drops one report in two (ADS-B and plots alike) in seconds 21 to 40: nothing
// counts them but the drill, the ledger finds each, the picture is entered once the third short
// frame of five is judged and held while it lasts, and tracks return on the tenth healthy frame.
// REQ: OA-DSP-146
#[test]
fn a_fusion_that_silently_drops_half_its_reports_steps_down_and_recovers() {
    let mut s = radar_session(false);
    let frames = fused_run(&mut s, 80, (12, true), &|sec| {
        if (21..=40).contains(&sec) {
            2
        } else {
            0
        }
    });
    let first = frames
        .iter()
        .position(|(raw, _)| *raw)
        .expect("a step down") as i64
        + 1;
    // The frame's shortfall is judged one frame after it is made: the third short frame is 23, so
    // the decision of frame 24 is the first raw one.
    assert!((23..=26).contains(&first), "first raw frame {first}");
    let last_raw = frames.iter().rposition(|(raw, _)| *raw).unwrap() as i64 + 1;
    assert!((50..=53).contains(&last_raw), "last raw frame {last_raw}");
    assert!(frames[..20].iter().all(|(raw, _)| !raw));
    assert!(frames[56..].iter().all(|(raw, _)| !raw));
    let c = surveillance_raw_fallback(&s).counts();
    assert_eq!(c.enters, 1);
    assert!(c.fused_drill_dropped > 100, "{c:?}");
    // Every report the drill dropped is a report with no counted disposition, of either kind.
    assert_eq!(
        c.fused_unexplained_adsb + c.fused_unexplained_plots,
        c.fused_drill_dropped,
        "{c:?}"
    );
    assert!(
        c.fused_unexplained_adsb > 0 && c.fused_unexplained_plots > 0,
        "{c:?}"
    );
    // The whole-run ledger holds each kind's drops: the sum of the fusion's own count and the
    // reports in no ending.
    let radar = surveillance_radar(&s).unwrap();
    let (total, st) = (radar.ledger_total(), radar.stats());
    assert!(
        st.adsb_drill_dropped > 0 && st.plots_drill_dropped > 0,
        "{st:?}"
    );
    assert_eq!(total.adsb_unexplained, st.adsb_drill_dropped, "{st:?}");
    assert_eq!(total.plots_unexplained, st.plots_drill_dropped, "{st:?}");
    assert_eq!(
        total.drill_dropped,
        st.adsb_drill_dropped + st.plots_drill_dropped
    );
    let first_change = surveillance_raw_fallback(&s).log()[0];
    assert!(first_change.to_raw);
    assert_eq!(
        first_change.cause,
        crate::raw_fallback::RawFallbackCause::ReportsDropped
    );
}

/// Five radars whose scans (5 s) fall in five different seconds, so that every second some radar
/// delivers its plots, as the many radars of a network do.
fn five_sites() -> RadarSites {
    let mut text = format!("{SITES_HEADER}\n");
    for k in 0..5 {
        text.push_str(&format!(
            "1\t{k}\tR{k}\t{:.5}\t-87.00000\t30.0\t5\t200\t0.000\t0.00000\n",
            40.5 + 0.25 * f64::from(k)
        ));
    }
    parse_sites(text.as_bytes()).expect("five-site table")
}

// Radar alone, on radars that scan in turn: the plots the fusion drops are found the same way and
// step the picture down, and the aircraft keep their tracks on the plots that are applied.
// REQ: OA-DSP-146
#[test]
fn a_fusion_that_silently_drops_plots_steps_down_with_no_ads_b() {
    let sites = five_sites();
    let mut s = surveillance_new(test_model(), test_config(100.0)).expect("session");
    surveillance_attach_radar(
        &mut s,
        &sites,
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .expect("attach");
    let mut rows = Vec::new();
    for site in 0..5 {
        for t in (1 + site as i64..=70).step_by(5) {
            for (dlat, dlon, _) in fleet(40) {
                rows.push(plot_row_at(
                    &sites,
                    site,
                    t * SECOND_NS,
                    at(t as f64, dlat, dlon),
                    None,
                    400,
                ));
            }
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    let mut next = 0;
    let mut raw_frames = Vec::new();
    for second in 1..=70_i64 {
        let t = second * SECOND_NS;
        surveillance_inject_fusion_drill(&mut s, if (31..=45).contains(&second) { 2 } else { 0 });
        surveillance_begin(&mut s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        let raw = surveillance_evaluate_tracking(&mut s, t, true);
        let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
        surveillance_finish_with_visibility(&mut s, None, !raw, reason).expect("frame");
        raw_frames.push(raw);
    }
    assert!(raw_frames.iter().any(|raw| *raw));
    assert!(raw_frames[..30].iter().all(|raw| !raw));
    assert!(!raw_frames[69]);
    let c = surveillance_raw_fallback(&s).counts();
    assert_eq!(c.fused_unexplained_adsb, 0);
    assert!(c.fused_drill_dropped > 100, "{c:?}");
    assert_eq!(c.fused_unexplained_plots, c.fused_drill_dropped, "{c:?}");
}

// Derivation: the Mode A code reaches the conflict alert for a radar-only aircraft (a radar key,
// from the radars' plots, which no plan can claim) and for an aircraft ADS-B and the radars both see
// (an address key, from the ADS-B report, the plan of which is the table's). Two aircraft on 1200
// and no plan are left out, under either key; the same flights with no code, with another code, or
// with a plan held for either address alert as they do when the flight table is not told
// (OA-CA-078).
// REQ: OA-CA-078
#[test]
fn the_pair_of_two_aircraft_on_code_1200_is_left_out_on_the_radar_path_and_the_fused_path() {
    let sites = sites();
    let pair = [(0.0, -0.2, 1.0), (0.0, 0.2, -1.0)];
    let radar = |code: Option<u16>| plots(&sites, 60, &pair, [code, code]);
    let alerts = |frames: &[SurveillanceFrame]| frames.iter().any(|f| !f.ca_open.is_empty());
    let left_out = |frames: &[SurveillanceFrame]| -> u64 {
        frames.iter().map(|f| f.ca_stats.untracked_pairs).sum()
    };
    let vfr = Some(0o1200);
    // Radar keys: the code is the radars'.
    let rows = radar(vfr);
    let mut s = radar_session(false);
    let frames = run_pair_with(&mut s, &rows, false, None, None);
    assert!(alerts(&frames), "radar keys, not told");
    assert_eq!(left_out(&frames), 0);
    let mut s = radar_session(false);
    let frames = run_pair_with(&mut s, &rows, false, Some(&[]), None);
    assert!(!alerts(&frames), "radar keys, 1200 and no plan");
    assert!(left_out(&frames) > 0);
    for (name, code) in [("2000", Some(0o2000)), ("no code", None)] {
        let mut s = radar_session(false);
        let frames = run_pair_with(&mut s, &radar(code), false, Some(&[]), None);
        assert!(alerts(&frames), "radar keys, {name}");
        assert_eq!(left_out(&frames), 0, "radar keys, {name}");
    }
    // Address keys: the code is the ADS-B report's, and a plan is the table's by address.
    let rows = radar(None);
    let mut s = radar_session(false);
    let frames = run_pair_with(&mut s, &rows, true, None, vfr);
    assert!(alerts(&frames), "address keys, not told");
    assert_eq!(left_out(&frames), 0);
    let mut s = radar_session(false);
    let frames = run_pair_with(&mut s, &rows, true, Some(&[]), vfr);
    assert!(!alerts(&frames), "address keys, 1200 and no plan");
    assert!(left_out(&frames) > 0);
    for (name, code) in [("2000", Some(0o2000)), ("no code", None)] {
        let mut s = radar_session(false);
        let frames = run_pair_with(&mut s, &rows, true, Some(&[]), code);
        assert!(alerts(&frames), "address keys, {name}");
        assert_eq!(left_out(&frames), 0, "address keys, {name}");
    }
    for held in [&[0x111111_u32][..], &[0x222222], &[0x111111, 0x222222]] {
        let mut s = radar_session(false);
        let frames = run_pair_with(&mut s, &rows, true, Some(held), vfr);
        assert!(alerts(&frames), "{held:?}");
        assert_eq!(left_out(&frames), 0, "{held:?}");
    }
    // A plan for an address the aircraft do not have changes nothing.
    let mut s = radar_session(false);
    let frames = run_pair_with(&mut s, &rows, true, Some(&[0x333333]), vfr);
    assert!(!alerts(&frames));
}

// ---- realistic arrival times (OA-REG-098) ---------------------------------------------

const MS: i64 = 1_000_000;

/// Radar A scans in 4.8 s (terminal), B in 12 s (en route).
fn timed_sites() -> RadarSites {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t4.8\t200\t0.000\t0.00000\n1\t1\tB\t41.50000\t-86.20000\t30.0\t12\t200\t0.000\t0.00000\n"
    );
    parse_sites(text.as_bytes()).expect("test site table")
}

/// A fixed spread of values in `0..n`, so that the arrival times are the same in every run.
fn spread(a: i64, b: i64, c: i64, n: i64) -> i64 {
    let x = (a as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((b as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F))
        .wrapping_add((c as u64).wrapping_mul(0x1656_67B1_9E37_79F9));
    ((x >> 29) % n as u64) as i64
}

/// The latency of each kind of report, milliseconds: the least and the most.
#[derive(Clone, Copy)]
struct Latency {
    radar_ms: (i64, i64),
    adsb_ms: (i64, i64),
}

const REALISTIC: Latency = Latency {
    radar_ms: (300, 2500),
    adsb_ms: (100, 1000),
};

const TIMED_AIRCRAFT: i64 = 12;

fn timed_address(i: i64) -> u32 {
    0xA00000 + u32::try_from(i).unwrap()
}

/// The north offset of aircraft `i`, degrees: 9 km apart, so nothing is ambiguous.
fn timed_lat(i: i64) -> f64 {
    -0.4 + 0.08 * i as f64
}

fn after(latency: (i64, i64), draw: (i64, i64, i64)) -> i64 {
    latency.0 + spread(draw.0, draw.1, draw.2, latency.1 - latency.0 + 1)
}

/// The radar rows of the timed traffic from 5 s to `seconds`, by receipt: each aircraft once a
/// scan of each radar, at its own instant of the scan.
fn timed_rows(sites: &RadarSites, seconds: i64, latency: Latency) -> Vec<RadarRow> {
    let mut rows = Vec::new();
    for (site, period_ms) in [(0usize, 4_800i64), (1, 12_000)] {
        for scan in 0..=seconds * 1000 / period_ms {
            for i in 0..TIMED_AIRCRAFT {
                let t_ms = scan * period_ms + spread(i, site as i64, 7, period_ms);
                if t_ms < 5_000 {
                    continue;
                }
                let (lat, lon) = at(t_ms as f64 / 1000.0, timed_lat(i), 0.0);
                let mut row = plot_row_at(sites, site, t_ms * MS, (lat, lon), None, 400);
                row.receipt_ns = (t_ms + after(latency.radar_ms, (i, scan, site as i64))) * MS;
                rows.push(row);
            }
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    rows
}

/// One report a second of each aircraft from 1 s to `seconds`, by receipt.
fn timed_reports(seconds: i64, latency: Latency) -> Vec<NormalizedEvent> {
    let mut events = Vec::new();
    for second in 1..seconds {
        for i in 0..TIMED_AIRCRAFT {
            let t_ms = second * 1000 + spread(i, second, 3, 1000);
            let mut event = adsb_event(
                second,
                timed_address(i),
                at(t_ms as f64 / 1000.0, timed_lat(i), 0.0),
                (SPEED_MPS * 1000.0) as i32,
            );
            event.source_ns = t_ms * MS;
            event.input_receipt_ns = (t_ms + after(latency.adsb_ms, (i, second, 5))) * MS;
            // The session takes an input at the cutoff that follows its arrival.
            event.receipt_ns = (event.input_receipt_ns + SECOND_NS - 1) / SECOND_NS * SECOND_NS;
            events.push(event);
        }
    }
    events.sort_by_key(|e| (e.receipt_ns, e.identity.aircraft_address));
    for (n, event) in events.iter_mut().enumerate() {
        event.sequence = n as u64 + 1;
    }
    events
}

/// Runs `seconds` frames, giving each what had arrived by its time, and calls `each` after it.
fn timed_run(
    s: &mut Surveillance,
    seconds: i64,
    latency: Latency,
    mut each: impl FnMut(&Surveillance, i64),
) {
    let rows = timed_rows(&timed_sites(), seconds, latency);
    let reports = timed_reports(seconds, latency);
    let (mut row, mut report) = (0, 0);
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = row + rows[row..].iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[row..end]);
        row = end;
        while let Some(event) = reports.get(report).filter(|e| e.receipt_ns <= t) {
            surveillance_event(s, event).expect("position");
            report += 1;
        }
        surveillance_finish(s, None).expect("frame");
        each(s, t);
    }
}

fn timed_session() -> Surveillance {
    let mut s = new_surveillance();
    surveillance_attach_radar(
        &mut s,
        &timed_sites(),
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .expect("attach radar");
    s
}

/// The names of the feed lines that say coverage is limited.
fn limited(s: &Surveillance, time_ns: i64) -> Vec<String> {
    feed_statuses_with_track_period(s, time_ns, SECOND_NS)
        .expect("feeds")
        .iter()
        .filter(|f| f.state == FeedState::CoverageLimited)
        .map(|f| {
            String::from_utf8_lossy(&f.name)
                .trim_end_matches('\0')
                .to_string()
        })
        .collect()
}

// REQ: OA-REG-098
#[test]
fn reports_that_arrive_with_realistic_latency_are_applied() {
    let mut s = timed_session();
    let mut lines = BTreeSet::new();
    timed_run(&mut s, 120, REALISTIC, |s, t| {
        lines.extend(limited(s, t));
    });
    let radar = surveillance_radar(&s).unwrap();
    let st = radar.stats();
    let tracker = oa_track::tracker_stats(radar.tracker());
    let share = |applied: u64, offered: u64| applied as f64 / offered as f64;
    let (plots, adsb) = (
        share(st.plots_applied, st.plots_in),
        share(st.adsb_applied, st.adsb_in),
    );
    let figures = format!(
        "plots applied {}/{} ({:.1} %), ADS-B applied {}/{} ({:.1} %), late plots {}, late \
         ADS-B {}, past the tracker's ring {} and window {}, lines {lines:?}",
        st.plots_applied,
        st.plots_in,
        100.0 * plots,
        st.adsb_applied,
        st.adsb_in,
        100.0 * adsb,
        st.plots_late,
        st.adsb_late,
        tracker.late_ring,
        tracker.late_window,
    );
    println!("{figures}");
    assert!(st.plots_in > 300 && st.adsb_in > 1000, "{figures}");
    // Every plot is of a reporting aircraft: a late one starts no second track beside it.
    assert_eq!(st.cand_confirmed, 0, "{figures}");
    assert!(plots >= 0.99 && adsb >= 0.99, "{figures}");
    assert_eq!(tracker.late_ring + tracker.late_window, 0, "{figures}");
    assert!(lines.is_empty(), "{figures}");
}

// REQ: OA-REG-098
#[test]
fn a_source_whose_reports_are_dropped_late_is_named_on_the_feed_lines() {
    let late = |latency| {
        let mut s = timed_session();
        let mut lines = BTreeSet::new();
        timed_run(&mut s, 60, latency, |s, t| {
            lines.extend(limited(s, t));
        });
        lines.into_iter().collect::<Vec<_>>()
    };
    let beyond = (30_000, 31_000);
    // Inside the input's 10 s time window and past the fusion's late bound.
    assert_eq!(
        late(Latency {
            radar_ms: (9_200, 9_800),
            adsb_ms: (0, 0),
        }),
        ["A", "B"]
    );
    // Refused by the input's time window.
    assert_eq!(
        late(Latency {
            radar_ms: beyond,
            adsb_ms: (0, 0),
        }),
        ["A", "B"]
    );
    assert_eq!(
        late(Latency {
            // Not 0: a time of day rounded past the receipt is refused.
            radar_ms: (10, 10),
            adsb_ms: beyond,
        }),
        ["ADSB"]
    );
    assert!(late(Latency {
        // Not 0: a time of day rounded past the receipt is refused.
        radar_ms: (10, 10),
        adsb_ms: (0, 0),
    })
    .is_empty());
}

/// [`timed_sites`] with scan periods of radar A and B as `periods` says, which the plots do not
/// follow: they come every 4.8 s and 12 s as before.
fn session_with_periods(periods: [&str; 2]) -> Surveillance {
    let [a, b] = periods;
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t{a}\t200\t0.000\t0.00000\n1\t1\tB\t41.50000\t-86.20000\t30.0\t{b}\t200\t0.000\t0.00000\n"
    );
    let mut s = new_surveillance();
    surveillance_attach_radar(
        &mut s,
        &parse_sites(text.as_bytes()).expect("test site table"),
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .expect("attach radar");
    s
}

// A radar whose table period is twice its real one or more loses half its plots, as second plots
// of a scan, and is named.
// REQ: OA-REG-098
#[test]
fn a_radar_whose_table_period_is_twice_its_real_one_is_named() {
    for (periods, want) in [
        (["9.6", "12"], &["A"][..]),
        (["12", "26"], &["A", "B"][..]),
        (["4.8", "12"], &[][..]),
    ] {
        let mut s = session_with_periods(periods);
        let mut lines = BTreeSet::new();
        timed_run(&mut s, 120, REALISTIC, |s, t| {
            lines.extend(limited(s, t));
        });
        assert_eq!(lines.into_iter().collect::<Vec<_>>(), want, "{periods:?}");
    }
}

/// Five radars in a row, for the frames whose feed lines do not all fit.
fn five_named_sites() -> RadarSites {
    let mut text = format!("{SITES_HEADER}\n");
    for (i, name) in ["A", "B", "C", "D", "E"].iter().enumerate() {
        text.push_str(&format!(
            "1\t{i}\t{name}\t4{i}.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n"
        ));
    }
    parse_sites(text.as_bytes()).expect("test site table")
}

// Every number of lost radars, of sources losing reports, of wrong clocks and of registration notices
// together, with a backlog and without: each kind that has something to say names or counts all of its own
// there and nothing else, and where there are more kinds than lines the last line counts all of the rest.
// REQ: OA-REG-098
#[test]
fn every_lost_radar_losing_source_and_notice_is_named_or_counted_with_its_own_kind() {
    for lost in 0..=5usize {
        let mut s = new_surveillance();
        surveillance_attach_radar(
            &mut s,
            &five_named_sites(),
            [7; 32],
            RadarFusionOptions { registration: true },
        )
        .expect("attach radar");
        for second in 1..=60 {
            surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
            if second == 1 {
                for sensor in 0..lost {
                    s.separation.note_marker(sensor, SECOND_NS);
                }
            }
            surveillance_finish(&mut s, None).expect("frame");
        }
        let all = (0..=5usize).flat_map(|losing| {
            (0..=5usize).flat_map(move |clocks| {
                (0..=5usize).flat_map(move |notices| {
                    [false, true].map(|backlog| (losing, clocks, backlog, notices))
                })
            })
        });
        for (losing, clocks, backlog, notices) in all {
            let radar = s.fusion.as_mut().unwrap();
            radar.test_losing(losing);
            radar.test_clocks(clocks, backlog);
            radar.test_notices = (0..notices)
                .map(|r| notice(r, FeedState::RegistrationSuspect { events: 1 }))
                .collect();
            let feeds =
                feed_statuses_with_track_period(&s, 60 * SECOND_NS, SECOND_NS).expect("feeds");
            let case = format!(
                "lost {lost}, losing {losing}, clocks {clocks}, backlog {backlog}, notices \
                 {notices}: {:?}",
                &feeds[5..]
            );
            assert!(feeds.len() <= oa_display::core::safety::MAX_FEEDS, "{case}");
            // The first of the losing sources is ADS-B; a radar that loses reports has that line alone.
            let clocks = clocks.saturating_sub(losing.saturating_sub(1));
            let want = [lost, losing, clocks, usize::from(backlog), notices];
            // Lines, and radars or sources named and counted, of each kind.
            let mut lines = [0usize; 5];
            let mut shown = [0usize; 5];
            let mut first = [None, None, None, None, None];
            let mut hidden = 0;
            for f in &feeds[5..] {
                let name = String::from_utf8_lossy(&f.name)
                    .trim_end_matches('\0')
                    .to_string();
                let kind = match f.state {
                    FeedState::Lost { .. } => 0,
                    FeedState::CoverageLimited if name == "BACKLOG" => 3,
                    FeedState::CoverageLimited => 1,
                    FeedState::ClockMismatch => 2,
                    FeedState::RegistrationSuspect { .. } | FeedState::RegistrationMore { .. } => 4,
                    FeedState::NoticesMore { notices } => {
                        assert_eq!(hidden, 0, "{case}");
                        hidden = usize::try_from(notices).unwrap();
                        assert!(hidden > 0, "{case}");
                        continue;
                    }
                    state => unreachable!("{case}: {state:?}"),
                };
                let count = name
                    .trim_start_matches('+')
                    .split_once(' ')
                    .map(|(n, _)| n.parse::<usize>().expect("a count"));
                lines[kind] += 1;
                shown[kind] += match (f.state, count) {
                    (FeedState::RegistrationMore { radars }, _) => usize::try_from(radars).unwrap(),
                    (_, Some(n)) => n,
                    (_, None) => {
                        first[kind].get_or_insert(name);
                        1
                    }
                };
            }
            let kinds = want.iter().filter(|n| **n > 0).count();
            let named = if kinds > 3 { 2 } else { kinds };
            let mut left_out = 0;
            let mut before = 0;
            for kind in 0..5 {
                if want[kind] == 0 {
                    assert_eq!(lines[kind], 0, "{case}");
                    continue;
                }
                before += 1;
                if before <= named {
                    assert!(lines[kind] > 0, "{case}");
                    assert_eq!(shown[kind], want[kind], "{case}");
                } else {
                    assert_eq!(lines[kind], 0, "{case}");
                    left_out += want[kind];
                }
            }
            assert_eq!(hidden, left_out, "{case}");
            // No line stays empty while a kind counts what a line could name.
            let all_named = want.iter().sum::<usize>() <= 3;
            assert!(
                all_named || feeds.len() == oa_display::core::safety::MAX_FEEDS,
                "{case}"
            );
            assert!(!all_named || lines == want, "{case}");
            assert!(
                lost == 0 || first[0].as_deref() == Some("A") || lines[0] == 1,
                "{case}"
            );
            assert!(first[1].as_deref().is_none_or(|n| n == "ADSB"), "{case}");
        }
    }
}

// The first traffic of these tests, each radar a plot every 2.5 s against a declared 5 s period:
// radar A's first track and radar B's reach their third hit in the same second, and neither sees
// the other's just born (the rows are w2-60's, one track for one aircraft).
// REQ: OA-REG-098
#[test]
fn two_radars_that_confirm_in_one_second_make_two_tracks_of_one_aircraft() {
    let sites = sites();
    let mut rows = Vec::new();
    for tenth in (10..=900).step_by(25) {
        for site in 0..2 {
            let t = tenth + if site == 1 { 25 } else { 0 };
            let second = t as f64 / 10.0;
            let at = at(second, 0.0, 0.0);
            rows.push(plot_row_at(&sites, site, t * 100_000_000, at, None, 400));
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    let mut s = radar_session(false);
    let frames = run(&mut s, 90, &rows, &[]);
    let tracks: Vec<usize> = frames.iter().map(|f| f.tracks.len()).collect();
    let first_two = tracks.iter().position(|&n| n == 2);
    let last_two = tracks.iter().rposition(|&n| n == 2);
    // Both from the 11th frame to the 41st, about half a minute, and then one.
    assert_eq!((first_two, last_two), (Some(10), Some(40)), "{tracks:?}");
}

// Thirty seconds with nothing and then all of it at once: what is too old is left out, and both
// radars and the ADS-B feed are named.
// REQ: OA-REG-098
#[test]
fn a_burst_after_a_gap_leaves_nothing_out_without_a_line() {
    let sites = sites();
    let mut s = radar_session(false);
    let mut lines = BTreeSet::new();
    let now = 31 * SECOND_NS;
    for second in 1..=45 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        if t == now {
            let mut rows = Vec::new();
            for sent in 1..=30 {
                for site in 0..2 {
                    let at = at(sent as f64, 0.0, 0.0);
                    let mut row = plot_row_at(&sites, site, sent * SECOND_NS, at, None, 400);
                    row.receipt_ns = now;
                    rows.push(row);
                }
                let mut event = adsb_event(sent, ADDRESS, at(sent as f64, 0.0, 0.0), 0);
                event.input_receipt_ns = now;
                event.receipt_ns = now;
                surveillance_event(&mut s, &event).expect("position");
            }
            surveillance_offer_radar(&mut s, &rows);
        }
        surveillance_finish(&mut s, None).expect("frame");
        lines.extend(limited(&s, t));
    }
    assert_eq!(
        lines.into_iter().collect::<Vec<_>>(),
        ["A", "ADSB", "B"],
        "every source that lost reports"
    );
    let st = s.fusion.as_ref().expect("fusion").stats();
    // Every report is either processed at its own time or counted as too old.
    assert_eq!(st.adsb_late + st.adsb_reopened, 30, "{st:?}");
    assert!(st.adsb_late >= 19, "{st:?}");
}

/// Runs `seconds` with each radar row received at its receipt stamp and an ADS-B report each
/// second, `age` seconds old, and returns the most sources named on any frame.
fn most_losing(s: &mut Surveillance, seconds: i64, mut rows: Vec<RadarRow>, age: i64) -> usize {
    rows.sort_by_key(|row| row.receipt_ns);
    let (mut next, mut most) = (0, 0);
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        if second > age {
            let mut event = adsb_event(
                second,
                ADDRESS,
                at((second - age) as f64, 0.0, 0.0),
                (SPEED_MPS * 1000.0) as i32,
            );
            event.source_ns = t - age * SECOND_NS;
            surveillance_event(s, &event).expect("position");
        }
        surveillance_finish(s, None).expect("frame");
        let radar = s.fusion.as_ref().expect("radar");
        let lines = crate::radar_fusion::SourceLine::ALL.map(|kind| radar.source_count(kind));
        most = most.max(lines.iter().sum());
    }
    most
}

/// The rows of the two radars, each received `delay` seconds after its time.
fn delayed_rows(sites: &RadarSites, delay: impl Fn(usize) -> i64) -> Vec<RadarRow> {
    let mut rows = plots(sites, 90, &[(0.0, 0.0, 1.0)], [None, None]);
    for (k, row) in rows.iter_mut().enumerate() {
        row.receipt_ns += delay(k) * SECOND_NS;
    }
    rows
}

// A feed that sends every plot twice, the second copy a frame after the first, loses nothing.
// REQ: OA-REG-098
#[test]
fn a_feed_that_sends_every_plot_twice_names_no_source() {
    let sites = sites();
    let mut rows = delayed_rows(&sites, |_| 0);
    rows.extend(delayed_rows(&sites, |_| 1));
    let mut s = radar_session(false);
    assert_eq!(most_losing(&mut s, 90, rows, 0), 0);
    let st = s.fusion.as_ref().expect("radar").stats();
    assert!(st.plots_duplicate > 20, "{st:?}");
}

// Ordinary latency from the first second, and a radar whose plots begin in the middle of the run.
// REQ: OA-REG-098
#[test]
fn ordinary_latency_at_start_up_and_a_radar_added_later_name_no_source() {
    let sites = sites();
    for first_of_b in [0, 45] {
        let mut rows = delayed_rows(&sites, |k| 1 + i64::from(k % 3 == 0));
        rows.retain(|row| row.sic != 1 || row.receipt_ns >= first_of_b * SECOND_NS);
        let mut s = radar_session(false);
        assert_eq!(most_losing(&mut s, 90, rows, 2), 0, "B from {first_of_b}");
    }
}

/// Seven seconds of both radars' rows held and then sent at once.
fn held_and_sent_at_once(sites: &RadarSites) -> Vec<RadarRow> {
    let mut rows = delayed_rows(sites, |_| 0);
    for row in &mut rows {
        if (20 * SECOND_NS..27 * SECOND_NS).contains(&row.receipt_ns) {
            row.receipt_ns = 27 * SECOND_NS;
        }
    }
    rows
}

// With the work limit low enough that processed seconds wait, nothing inside the 10 s is dropped
// and no source is named; a wait that passes 10 s is a loss, and its source is named.
// REQ: OA-REG-098
#[test]
fn seconds_that_wait_for_the_work_limit_are_not_dropped_and_a_wait_past_the_bound_is_named() {
    let sites = sites();
    let run = |max: Option<u64>| {
        let mut s = radar_session(false);
        if let Some(max) = max {
            surveillance_late_work_max(&mut s, max);
        }
        let losing = most_losing(&mut s, 60, held_and_sent_at_once(&sites), 0);
        (losing, *s.fusion.as_ref().expect("radar").stats())
    };
    let (_, free) = run(None);
    let (losing, held) = run(Some(1));
    assert!(held.late_work_waits > 0, "{held:?}");
    assert_eq!((losing, held.plots_late, held.plots_past_window), (0, 0, 0));
    assert_eq!(
        held.plots_applied + held.plots_superseded,
        free.plots_applied + free.plots_superseded
    );
    // Nothing of a processed second is ever taken: every row, two seconds late, waits past the
    // bound.
    let mut s = radar_session(false);
    surveillance_late_work_max(&mut s, 0);
    let losing = most_losing(&mut s, 90, delayed_rows(&sites, |_| 2), 0);
    let never = *s.fusion.as_ref().expect("radar").stats();
    assert!(never.plots_late > 5, "{never:?}");
    assert!(losing >= 1, "{never:?}");
}

// Derivation: what one ADS-B report costs the session with radar to have its callsign read: kept at
// the offer, looked up and noted at the frame. The time of the whole offer and frame is printed
// beside it, so the share is seen.
#[test]
#[ignore = "a release measurement, run on request"]
fn the_cost_of_reading_a_callsign_with_radar() {
    const AIRCRAFT: u32 = 10_000;
    const ROUNDS: u32 = 50;
    let profile = crate::runtime::RegionalRunProfile::scale_tracks().surveillance;
    let s = surveillance_new_with_profile(test_model(), test_config(100.0), profile);
    let mut s = attached(s.expect("session"), false);
    let address = |k: u32| ADDRESS + 1 + k;
    let mut whole = std::time::Duration::ZERO;
    for second in 1..=10 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        let events: Vec<_> = (0..AIRCRAFT)
            .map(|k| {
                let (row, column) = (f64::from(k / 100), f64::from(k % 100));
                let place = at(second as f64, row * 0.05, column * 0.05);
                let mut event = adsb_event(second, address(k), place, (SPEED_MPS * 1000.0) as i32);
                event.sequence = u64::try_from(second).unwrap() * 10_000 + u64::from(k);
                if let EventKind::Position { track_callsign, .. } = &mut event.kind {
                    *track_callsign = Some(*b"UAL101\0\0");
                }
                event
            })
            .collect();
        let start = std::time::Instant::now();
        for event in &events {
            surveillance_event(&mut s, event).expect("position");
        }
        surveillance_finish(&mut s, None).expect("frame");
        whole = start.elapsed();
    }
    let reports: Vec<(u32, i64)> = (0..AIRCRAFT)
        .filter_map(|k| {
            let read = surveillance_radar(&s).unwrap().last_adsb_ns(address(k));
            read.map(|at_ns| (address(k), at_ns))
        })
        .collect();
    assert!(reports.len() > 9_900, "{} are tracks", reports.len());
    let start = std::time::Instant::now();
    for _ in 0..ROUNDS {
        let radar = s.fusion.as_mut().unwrap();
        for &(address, at_ns) in &reports {
            radar.offer_callsign(address, at_ns, (0, 0), Some(*b"UAL101\0\0"));
        }
        note_fused_callsigns(&mut s);
    }
    let each = start.elapsed().as_nanos() / (u128::from(ROUNDS) * reports.len() as u128);
    println!(
        "callsign with radar: {each} ns a report; its offer and frame {} ns a report, {AIRCRAFT} aircraft",
        whole.as_nanos() / u128::from(AIRCRAFT)
    );
}
