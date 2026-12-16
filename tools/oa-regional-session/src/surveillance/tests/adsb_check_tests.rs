//! The ADS-B position check in the session (OA-REG-105 to 107): fed from the fusion, the doubt mark
//! reaches the drawn block, the counts keep their ledger, a session with no radar has none of it,
//! and the same inputs give the same results. Synthetic only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::{parse_sites, RadarRow, RadarSites, SITES_HEADER};
use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, ms_to_time128, Block, SourceId};
use oa_track::radar::{polar_of, radar_geom};

const ADDRESS: u32 = 0xABC123;
/// Eastward speed, metres a second, and the longitude it makes a second at 41 degrees north.
const SPEED_MPS: f64 = 200.0;
const DEG_LON_PER_S: f64 = SPEED_MPS / (111_320.0 * 0.7547);
/// 0.03 degree of latitude, about 3.3 km.
const SPOOF_DEG: f64 = 0.03;

fn sites() -> RadarSites {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n1\t1\tB\t41.50000\t-86.20000\t30.0\t5\t200\t0.000\t0.00000\n"
    );
    parse_sites(text.as_bytes()).expect("test site table")
}

/// The aircraft's true place at `second`: east along 41 N from 87 W at 1 s, the aircraft of lane
/// `lane` 0.02 degree (2.2 km) further north than the one before.
fn truth(second: f64, lane: u32) -> (f64, f64) {
    (
        41.0 + 0.02 * f64::from(lane),
        -87.0 + DEG_LON_PER_S * (second - 1.0),
    )
}

/// One CAT048 row of site `site` seeing the aircraft at `t_ns`, with its Mode S address.
fn plot_row(sites: &RadarSites, site: usize, t_ns: i64, address: u32, lane: u32) -> RadarRow {
    let list = sites.fusion_sites();
    let g = radar_geom(&list[site]);
    let (lat, lon) = truth(t_ns as f64 / 1e9, lane);
    let (range_m, az) = polar_of(&g, lat, lon, 10_000.0 * 0.3048);
    let row = &sites.rows()[site];
    let rec = Cat048 {
        source: SourceId {
            sac: row.sac,
            sic: row.sic,
        },
        time_of_day: Some(ms_to_time128(u32::try_from(t_ns / 1_000_000).unwrap())),
        descriptor: Some(Trd048 {
            typ: 5,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar {
            rho: (range_m / 7.234375).round() as u16,
            theta: ((az / 360.0 * 65_536.0).round() as u32 % 65_536) as u16,
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: 400,
        }),
        address: Some(address),
        ..Cat048::default()
    };
    RadarRow {
        receipt_ns: t_ns,
        sac: row.sac,
        sic: row.sic,
        block: encode_block(&Block::Cat048(vec![rec])).unwrap(),
    }
}

/// The plots of both radars over `seconds`, radar A on the 5 s grid and B 2.5 s after it.
fn plots(sites: &RadarSites, seconds: i64, address: u32, lane: u32) -> Vec<RadarRow> {
    let mut rows = Vec::new();
    for tenth in (10..=seconds * 10).step_by(25) {
        for site in 0..2 {
            let t = tenth + if site == 1 { 25 } else { 0 };
            rows.push(plot_row(sites, site, t * 100_000_000, address, lane));
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    rows
}

/// The ADS-B report of second `second`, `dlat` degrees north of the truth.
fn adsb_event(second: i64, dlat: f64, lane: u32) -> NormalizedEvent {
    let address = ADDRESS + lane;
    let t = second * SECOND_NS;
    let mut event = position(t, t, address, u64::try_from(second).unwrap() * 100 + 7);
    event.identity.flight_gufi = u128::from(address);
    let (lat, lon) = truth(second as f64, lane);
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        east_mmps,
        ..
    } = &mut event.kind
    {
        *latitude_e7 = ((lat + dlat) * 1e7).round() as i32;
        *longitude_e7 = (lon * 1e7).round() as i32;
        *altitude_ft = Some(10_000);
        *east_mmps = (SPEED_MPS * 1000.0) as i32;
    }
    event
}

/// A session on the 1920 x 1080 frame, with radar fusion attached.
fn radar_session() -> Surveillance {
    let big = SurveillanceProfile {
        frame_width: 1920,
        frame_height: 1080,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    let mut s =
        surveillance_new_with_profile(test_model(), test_config(100.0), big).expect("session");
    surveillance_attach_radar(
        &mut s,
        &sites(),
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .expect("attach radar");
    s
}

/// What a frame of the session gives, for comparing two runs.
type Seen = (Option<crate::adsb_check::AdsbCheckFrame>, [u8; 32]);

/// Runs seconds 1 to `seconds` with the ADS-B reports `dlat` north of the truth, drawing every
/// block with the traffic policy the runtime gives a track, and returns what each frame gave and
/// the text rows of the last.
fn run(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    dlat: f64,
) -> (Vec<Seen>, Vec<String>) {
    run_lanes(s, seconds, rows, dlat, 1)
}

fn run_lanes(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    dlat: f64,
    lanes: u32,
) -> (Vec<Seen>, Vec<String>) {
    let mut next = 0;
    let mut seen = Vec::new();
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        for lane in 0..lanes {
            surveillance_event(s, &adsb_event(second, dlat, lane)).expect("position");
        }
        let mut policy = |track: &ObservedTrack, _: Option<TrackCallsignEvidence>| {
            Ok(oa_display::core::traffic::TrafficBlockPolicy {
                address: track.address,
                detail: oa_display::core::traffic::TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                identity_claims: 0,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        let frame = surveillance_finish_with_traffic_policy_and_track_period(
            s,
            None,
            true,
            None,
            &mut policy,
            SECOND_NS,
        )
        .expect("frame");
        seen.push((surveillance_adsb_check(s), frame.frame_sha256));
    }
    let text = surveillance_text_rows(s)
        .unwrap()
        .into_iter()
        .map(|row| row.text)
        .collect();
    (seen, text)
}

fn assert_ledger(c: &crate::adsb_check::CheckCounts) {
    assert_eq!(
        c.plots_seen,
        c.checked
            + c.no_report_in_window
            + c.refused
            + c.not_comparable
            + c.unconfirmed_single_radar
            + c.radars_inconsistent,
        "{c:?}"
    );
    assert_eq!(
        c.reports_seen,
        c.reports_compared + c.reports_no_plot_in_window + c.reports_not_held + c.reports_held,
        "{c:?}"
    );
}

// An aircraft whose ADS-B reports and radar plots agree is compared again and again, is never
// marked and counts no suspect; every plot and report ends in one counted outcome.
// REQ: OA-REG-105
#[test]
fn an_aircraft_whose_reports_agree_with_the_radar_is_checked_and_not_marked() {
    let rows = plots(&sites(), 60, ADDRESS, 0);
    let mut s = radar_session();
    let (seen, text) = run(&mut s, 60, &rows, 0.0);
    let check = seen.last().unwrap().0.clone().expect("the check is on");
    assert!(check.counts.checked >= 15, "{:?}", check.counts);
    assert_eq!(check.counts.checked_outside, 0, "{:?}", check.counts);
    assert!(check.doubt.is_empty() && check.areas.is_empty());
    assert_ledger(&check.counts);
    assert!(!text.iter().any(|row| row.contains("POS?")), "{text:?}");
    assert_eq!(check.counts.events_lost, 0);
}

// ADS-B reports 3.3 km from where radar sees the aircraft are outside the bound each time; the
// aircraft is suspect, the engine marks it and the scope draws `POS?` on its block.
// REQ: OA-REG-105, OA-REG-106
#[test]
fn reports_far_from_the_radar_make_the_aircraft_suspect_and_the_block_says_so() {
    let rows = plots(&sites(), 60, ADDRESS, 0);
    let mut s = radar_session();
    let (seen, text) = run(&mut s, 60, &rows, SPOOF_DEG);
    let check = seen.last().unwrap().0.clone().unwrap();
    assert!(check.counts.checked_outside >= 4, "{:?}", check.counts);
    assert_eq!(check.doubt, vec![ADDRESS], "{:?}", check.counts);
    assert_eq!(check.suspects + check.stale_suspects, 1);
    assert!(text.iter().any(|row| row.contains("POS?")), "{text:?}");
    assert_ledger(&check.counts);
    // Not before the fourth outside result.
    let first = seen
        .iter()
        .position(|(c, _)| c.as_ref().is_some_and(|c| !c.doubt.is_empty()))
        .unwrap();
    assert!(seen[first - 1].0.as_ref().unwrap().counts.checked_outside < 4);
}

// The mark changes the picture of the aircraft that carries it and no other frame.
// REQ: OA-REG-106
#[test]
fn the_mark_is_in_the_picture_only_from_the_frame_that_raises_it() {
    let rows = plots(&sites(), 60, ADDRESS, 0);
    let (mut bad, mut good) = (radar_session(), radar_session());
    let (b, _) = run(&mut bad, 60, &rows, SPOOF_DEG);
    let (g, _) = run(&mut good, 60, &rows, 0.0);
    let first = b
        .iter()
        .position(|(c, _)| c.as_ref().is_some_and(|c| !c.doubt.is_empty()))
        .unwrap();
    assert!(first > 4 && first < 59, "{first}");
    // Before the mark the two pictures differ only by the aircraft's place (3.3 km), not by a tag:
    // the marked frame is the first whose text differs from the same frame with no mark drawn.
    assert_ne!(b[first].1, g[first].1);
}

// The same inputs give the same counts, the same marks and the same pictures, frame by frame.
// REQ: OA-REG-105
#[test]
fn the_same_inputs_give_the_same_results() {
    let rows = plots(&sites(), 45, ADDRESS, 0);
    let (mut a, mut b) = (radar_session(), radar_session());
    let (first, _) = run(&mut a, 45, &rows, SPOOF_DEG);
    let (second, _) = run(&mut b, 45, &rows, SPOOF_DEG);
    assert_eq!(first, second);
    assert!(first.last().unwrap().0.as_ref().unwrap().counts.checked > 0);
}

// A session with no radar fusion has no check: nothing published, nothing drawn.
// REQ: OA-REG-105
#[test]
fn a_session_without_radar_fusion_has_no_check() {
    let mut s = surveillance_new(test_model(), test_config(100.0)).expect("session");
    for second in 1..=5 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        surveillance_event(&mut s, &adsb_event(second, SPOOF_DEG, 0)).unwrap();
        surveillance_finish(&mut s, None).unwrap();
    }
    assert!(surveillance_adsb_check(&s).is_none());
}

// The check's tables are listed in the start-time memory check with the fusion on, and not with it
// off, and the fusion's record is part of the fusion's reserved bytes.
// REQ: OA-REG-105
#[test]
fn the_memory_rows_list_the_check_only_with_fusion() {
    let on = radar_session();
    let mut rows = crate::scale_memory::Rows::default();
    memory_rows(&on, &mut rows);
    assert!(
        rows.rows()
            .iter()
            .any(|r| r.name == "ADS-B position check tables"),
        "listed"
    );
    let off = surveillance_new(test_model(), test_config(100.0)).unwrap();
    let mut rows = crate::scale_memory::Rows::default();
    memory_rows(&off, &mut rows);
    assert!(rows
        .rows()
        .iter()
        .all(|r| !r.name.contains("ADS-B position check")));
}

// Three aircraft, each reported 3.3 km from where radar sees it and all near one place, are three
// suspects and one area; the scope draws the area's outline as one more closed polyline than a
// picture with no area has, and the frame lists the area with its cell, count and times.
// REQ: OA-REG-107
#[test]
fn three_suspect_aircraft_near_one_place_make_an_area_the_scope_outlines() {
    let sites = sites();
    let mut rows: Vec<RadarRow> = (0..3)
        .flat_map(|lane| plots(&sites, 90, ADDRESS + lane, lane))
        .collect();
    rows.sort_by_key(|row| row.receipt_ns);
    let mut bad = radar_session();
    let (seen, _) = run_lanes(&mut bad, 90, &rows, SPOOF_DEG, 3);
    let check = seen.last().unwrap().0.clone().unwrap();
    assert_eq!(
        check.suspects + check.stale_suspects,
        3,
        "{:?}",
        check.counts
    );
    assert_eq!(check.areas.len(), 1, "{:?}", check.areas);
    let area = check.areas[0];
    assert_eq!(area.kind, crate::interference::AreaKind::Disagreement);
    assert!(area.aircraft >= 3 && area.first_ns <= area.last_ns);
    assert_eq!(check.grid.begun, 1);
    // The outline is drawn with the controls, as the special-use outlines are: a closed polyline
    // of the cell's four corners and the first again.
    let interaction = oa_display::interaction::interaction_new();
    surveillance_present_controls(&mut bad, &interaction, "").expect("controls");
    let outlined = bad.scope.list.polylines.len.len();
    let mut good = radar_session();
    let (seen, _) = run_lanes(&mut good, 90, &rows, 0.0, 3);
    assert!(seen.last().unwrap().0.as_ref().unwrap().areas.is_empty());
    surveillance_present_controls(&mut good, &interaction, "").expect("controls");
    assert_eq!(outlined, good.scope.list.polylines.len.len() + 1);
    assert_eq!(*bad.scope.list.polylines.len.last().unwrap(), 5);
    assert_eq!(
        *bad.scope.list.polylines.colour.last().unwrap(),
        oa_display::core::sua_outline::INTERFERENCE_COLOUR
    );
}

// With one radar, a report displaced against its plots is never a suspect: the check has nothing
// to tell the displacement from the radar's own offset, so it counts the results and draws nothing.
// REQ: OA-REG-105
#[test]
fn a_session_with_one_radar_never_marks_an_aircraft() {
    let text =
        format!("{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n");
    let one = parse_sites(text.as_bytes()).expect("one site");
    let rows: Vec<RadarRow> = (10..=600)
        .step_by(25)
        .map(|tenth| plot_row(&one, 0, tenth * 100_000_000, ADDRESS, 0))
        .collect();
    let big = SurveillanceProfile {
        frame_width: 1920,
        frame_height: 1080,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), big).unwrap();
    surveillance_attach_radar(
        &mut s,
        &one,
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .unwrap();
    let (seen, text) = run(&mut s, 60, &rows, SPOOF_DEG);
    let check = seen.last().unwrap().0.clone().unwrap();
    assert!(
        check.counts.unconfirmed_single_radar >= 10,
        "{:?}",
        check.counts
    );
    assert_eq!((check.counts.checked_outside, check.suspects), (0, 0));
    assert!(check.doubt.is_empty() && check.areas.is_empty());
    assert!(!text.iter().any(|row| row.contains("POS?")));
    assert_ledger(&check.counts);
}
