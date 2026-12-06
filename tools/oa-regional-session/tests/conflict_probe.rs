//! The conflict-probe cycle and aircraft list the regional session publishes (A8, OA-REG-073).
//! The separation values are the probe's development values, not facility minima.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_airspace::core::geom::build_area_e7;
use oa_flight::trajectory::{great_circle_m, Place};
use oa_regional_session::cli::synthetic_model;
use oa_regional_session::probe_cycle::{
    AlertStatus, NotProbed, ProbeAircraft, ProbeCycle, ProbeState, ProbeTarget, SuaBasis,
    SuaNotLoaded, SuaSchedule, SuaVolume, MAX_PROBE_SUA_VOLUMES, PROBE_CYCLE_FRAMES,
    PROBE_DEVELOPMENT_HORIZONTAL_M, PROBE_DEVELOPMENT_VERTICAL_FT,
};
use oa_regional_session::runtime::{
    regional_new, regional_set_probe_solve_budget, regional_set_sua_volumes, regional_step,
    RegionalFrame, RegionalRuntime,
};
use oa_regional_session::surveillance::{ObservedTrack, SurveillanceConfig};
use oa_regional_session::{parse_event_line, NormalizedEvent, ReceiptBatch};

const SECOND: i64 = 1_000_000_000;
const EAST_ROUTE: &str = "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-";
const EAST_HASH: &str = "2f6fb15ca1faf3d7d3f4f082096b670efc91dbe6f4d44c0ac4a57c713e181840";
const WEST_ROUTE: &str = "FIX:FIXB:K1:1:- DCT:FIXA:K1:1:-";
const WEST_HASH: &str = "d3df3b47d6d0208e687f8a22e4a3362d84e53e9068789988f2416f3fad24feea";
const SPEED_MPS: f64 = 100.0;

/// One synthetic flight: the plan, its route and its straight-line track.
#[derive(Clone, Copy)]
struct Spec {
    number: u128,
    address: u32,
    lat_deg: f64,
    lon_deg: f64,
    /// Eastward speed in metres per second; the track moves in longitude only.
    east_mps: f64,
    route: Option<(&'static str, &'static str)>,
    cursor: Option<&'static str>,
    /// Plan status the flight is filed with.
    plan_state: u8,
}

fn east_flight(number: u128, lat_deg: f64, lon_deg: f64) -> Spec {
    Spec {
        number,
        address: 0xabc100 + u32::try_from(number).unwrap(),
        lat_deg,
        lon_deg,
        east_mps: SPEED_MPS,
        route: Some((EAST_ROUTE, EAST_HASH)),
        cursor: Some("FIX:FIXB:K1:1:-"),
        plan_state: 2,
    }
}

fn west_flight(number: u128, lat_deg: f64, lon_deg: f64) -> Spec {
    Spec {
        east_mps: -SPEED_MPS,
        route: Some((WEST_ROUTE, WEST_HASH)),
        cursor: Some("FIX:FIXA:K1:1:-"),
        ..east_flight(number, lat_deg, lon_deg)
    }
}

fn plan(spec: &Spec) -> String {
    format!("PLAN{:08}", spec.number)
}

fn callsign(spec: &Spec) -> String {
    format!("ABC{:03}", spec.number)
}

fn e7(degrees: f64) -> i64 {
    (degrees * 1e7).round() as i64
}

/// Where the straight-line track is `seconds` after the start.
fn position(spec: &Spec, seconds: i64) -> (i64, i64) {
    let metres_per_degree = 111_320.0 * spec.lat_deg.to_radians().cos();
    let lon = spec.lon_deg + spec.east_mps * seconds as f64 / metres_per_degree;
    (e7(spec.lat_deg), e7(lon))
}

struct Feed {
    specs: Vec<Spec>,
    surveillance_sequence: u64,
    flight_sequence: u64,
    route_sequence: u64,
}

impl Feed {
    fn new(specs: &[Spec]) -> Self {
        Self {
            specs: specs.to_vec(),
            surveillance_sequence: 0,
            flight_sequence: 0,
            route_sequence: 0,
        }
    }

    fn event(t: i64, sequence: u64, source: &str, spec: &Spec, body: &str) -> NormalizedEvent {
        let gufi = if source == "SURVEILLANCE" {
            0
        } else {
            spec.number
        };
        parse_event_line(&format!(
            "v1\t{t}\t{t}\t{sequence}\t{source}\t{gufi:032X}\t{:06X}\tZAU1\t{body}",
            spec.address
        ))
        .expect("valid synthetic row")
    }

    /// Frame `second` (1-based): the first one also files every plan and route. Rows go out by
    /// source, surveillance then flight then route, as the session's receipt order expects.
    fn batch(&mut self, second: i64) -> ReceiptBatch {
        let t = second * SECOND;
        let (mut tracks, mut plans, mut routes) = (Vec::new(), Vec::new(), Vec::new());
        for spec in self.specs.clone() {
            let (lat, lon) = position(&spec, second - 1);
            self.surveillance_sequence += 1;
            tracks.push(Self::event(
                t,
                self.surveillance_sequence,
                "SURVEILLANCE",
                &spec,
                &format!(
                    "POS\t{lat}\t{lon}\t10000\t{}\t0\t0\tCALLSIGN\t{}",
                    (spec.east_mps * 1000.0) as i64,
                    callsign(&spec)
                ),
            ));
            if second != 1 {
                continue;
            }
            let plan = plan(&spec);
            for body in [
                format!("FLIGHT\tPLAN\t{plan}\t{}", spec.plan_state),
                "FLIGHT\tADDRESS".into(),
                format!("FLIGHT\tIDENTITY_PARTIAL\t{}\t-\t-", callsign(&spec)),
                "FLIGHT\tASSIGNED\t12000".into(),
                "FLIGHT\tOWNER\tSECTOR1".into(),
            ] {
                self.flight_sequence += 1;
                plans.push(Self::event(t, self.flight_sequence, "FLIGHT", &spec, &body));
            }
            if let Some((route, _)) = spec.route {
                self.route_sequence += 1;
                routes.push(Self::event(
                    t,
                    self.route_sequence,
                    "ROUTE",
                    &spec,
                    &format!("FILED_ROUTE\t{plan}\tFIXB\t{route}"),
                ));
            }
            if let (Some((_, hash)), Some(fix)) = (spec.route, spec.cursor) {
                self.route_sequence += 1;
                routes.push(Self::event(
                    t,
                    self.route_sequence,
                    "ROUTE",
                    &spec,
                    &format!("CURSOR\t{plan}\t{hash}\t{fix}"),
                ));
            }
        }
        tracks.extend(plans);
        tracks.extend(routes);
        ReceiptBatch {
            receipt_ns: t,
            source_clock_regressions: 0,
            events: tracks,
        }
    }
}

fn runtime() -> RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -860000000,
            range_nm: 180.0,
        },
    )
    .unwrap()
}

/// Run `frames` one-second frames of the feed and return every published frame.
fn run(engine: &mut RegionalRuntime, specs: &[Spec], frames: i64) -> Vec<RegionalFrame> {
    let mut feed = Feed::new(specs);
    (1..=frames)
        .map(|second| regional_step(engine, &feed.batch(second)).unwrap())
        .collect()
}

fn cycle_frame(frames: &[RegionalFrame]) -> &ProbeCycle {
    frames
        .last()
        .and_then(|frame| frame.conflict_probe.as_ref())
        .expect("the last frame is a probe-cycle frame")
}

fn track(frame: &RegionalFrame, address: u32) -> ObservedTrack {
    *frame
        .surveillance
        .tracks
        .iter()
        .find(|track| track.address == address)
        .expect("the flight is tracked")
}

fn place(track: &ObservedTrack) -> Place {
    Place {
        lat_deg: f64::from(track.lat_e7) / 1e7,
        lon_deg: f64::from(track.lon_e7) / 1e7,
    }
}

fn row(cycle: &ProbeCycle, address: u32) -> &ProbeAircraft {
    cycle
        .aircraft
        .iter()
        .find(|row| row.key.aircraft_address == address)
        .expect("one aircraft-list row per active flight")
}

fn volume(schedule: SuaSchedule) -> SuaVolume {
    // About 0.2 degrees square, 0.5 degrees east of the eastbound flight's start.
    let ring = [
        (409_000_000, -865_000_000),
        (409_000_000, -863_000_000),
        (411_000_000, -863_000_000),
        (411_000_000, -865_000_000),
    ];
    let rings: [&[(i32, i32)]; 1] = [&ring];
    SuaVolume {
        designation: "R-TEST".into(),
        area: build_area_e7(&rings, 0.0).expect("test polygon"),
        floor_msl_ft: 9_000,
        ceiling_msl_ft: 11_000,
        schedule,
        sua_id: None,
        basis: SuaBasis::Source,
    }
}

// REQ: OA-ENC-023, OA-REG-073
#[test]
fn the_probe_runs_on_every_fifth_frame_and_not_between() {
    assert_eq!(PROBE_CYCLE_FRAMES, 5);
    let mut engine = runtime();
    let frames = run(&mut engine, &[east_flight(1, 41.0, -87.0)], 10);
    for (index, frame) in frames.iter().enumerate() {
        let sequence = u64::try_from(index + 1).unwrap();
        assert_eq!(frame.sequence, sequence);
        match frame.conflict_probe.as_ref() {
            Some(cycle) => {
                assert!(sequence == 5 || sequence == 10);
                assert_eq!(cycle.frame_sequence, sequence);
                assert_eq!(cycle.state_ms, i64::try_from(sequence).unwrap() * 1000);
            }
            None => assert!(sequence != 5 && sequence != 10),
        }
    }
}

// Two flights flying toward each other on one airway close at 200 m/s from the gap between
// their tracks; the first loss is when that gap reaches the development horizontal value.
// REQ: OA-ENC-023, OA-REG-073
#[test]
fn converging_flights_each_get_one_alert_at_the_expected_time() {
    let mut engine = runtime();
    let a = east_flight(1, 41.0, -87.0);
    let b = west_flight(2, 41.0, -85.0);
    let frames = run(&mut engine, &[a, b], 5);
    let last = frames.last().unwrap();
    let cycle = cycle_frame(&frames);

    assert_eq!(
        cycle.development_horizontal_m,
        PROBE_DEVELOPMENT_HORIZONTAL_M
    );
    assert_eq!(cycle.development_vertical_ft, PROBE_DEVELOPMENT_VERTICAL_FT);
    assert_eq!(cycle.development_horizontal_m, 9_260.0);
    assert_eq!(cycle.development_vertical_ft, 1_000.0);
    assert_eq!((cycle.active_flights, cycle.probed_flights), (2, 2));
    assert_eq!((cycle.pairs_probed, cycle.pairs_refused), (1, 0));
    assert_eq!(cycle.not_probed, Default::default());
    assert_eq!(cycle.aircraft.len(), 2);

    let (ta, tb) = (track(last, a.address), track(last, b.address));
    let gap_m = great_circle_m(place(&ta), place(&tb));
    let closing_mps = (f64::from(ta.east_mmps) - f64::from(tb.east_mmps)) / 1000.0;
    let expected_ms = (gap_m - PROBE_DEVELOPMENT_HORIZONTAL_M) / closing_mps * 1000.0;
    for (this, other) in [(a, b), (b, a)] {
        let alerts = &row(cycle, this.address).alerts;
        assert_eq!(alerts.len(), 1, "one alert for the pair");
        let alert = &alerts[0];
        let key = match &alert.target {
            ProbeTarget::Aircraft(key) => Some(key),
            ProbeTarget::Airspace { .. } | ProbeTarget::DeferredPairs { .. } => None,
        }
        .expect("an aircraft alert");
        assert_eq!(key.aircraft_address, other.address);
        assert!(
            (alert.time_to_loss_ms.unwrap() as f64 - expected_ms).abs() < 2_000.0,
            "{:?} ms against {expected_ms} ms",
            alert.time_to_loss_ms
        );
        // Head-on on one airway: they meet, so the closest approach is near zero.
        assert!(alert.min_horizontal_m.unwrap() < 1_000.0);
        assert!(alert.min_vertical_ft.unwrap() < 1_000.0);
    }
    assert_eq!(
        row(cycle, a.address).alerts[0].time_to_loss_ms,
        row(cycle, b.address).alerts[0].time_to_loss_ms
    );
}

// REQ: OA-ENC-023, OA-REG-073
#[test]
fn flights_flying_apart_or_far_apart_get_no_alert() {
    let mut engine = runtime();
    // Both eastbound at the same speed and 30 km apart: they never close.
    let frames = run(
        &mut engine,
        &[east_flight(1, 41.0, -87.0), east_flight(2, 41.0, -86.65)],
        5,
    );
    let cycle = cycle_frame(&frames);
    // Their paths overlap but they are 30 km apart at every instant: provably clear, so not probed
    // and not deferred.
    assert_eq!(cycle.probed_flights, 2);
    assert_eq!(
        (
            cycle.pairs_probed,
            cycle.pairs_prefiltered,
            cycle.pairs_prefiltered_by_segments,
            cycle.pairs_deferred
        ),
        (0, 1, 1, 0)
    );
    assert!(cycle.aircraft.iter().all(|row| row.alerts.is_empty()));
}

// REQ: OA-ENC-023, OA-REG-073
#[test]
fn a_flight_through_active_airspace_alerts_and_the_same_airspace_inactive_does_not() {
    let flight = east_flight(1, 41.0, -87.0);
    let mut engine = runtime();
    regional_set_sua_volumes(&mut engine, vec![volume(SuaSchedule::Continuous)]).unwrap();
    let frames = run(&mut engine, &[flight], 5);
    let last = frames.last().unwrap();
    let cycle = cycle_frame(&frames);
    assert_eq!(cycle.sua_volumes, 1);
    assert_eq!(cycle.sua_inactive, 0);
    let alerts = &row(cycle, flight.address).alerts;
    assert_eq!(alerts.len(), 1);
    assert_eq!(
        alerts[0].target,
        ProbeTarget::Airspace {
            index: 0,
            designation: "R-TEST".into()
        }
    );
    assert_eq!(alerts[0].min_horizontal_m, None);
    assert_eq!(alerts[0].min_vertical_ft, None);
    // The entry is the volume's western edge, found on a grid of at most 30 s.
    let from = place(&track(last, flight.address));
    let edge_m = great_circle_m(
        from,
        Place {
            lat_deg: 41.0,
            lon_deg: -86.5,
        },
    );
    let expected_ms = edge_m / SPEED_MPS * 1000.0;
    let entry_ms = alerts[0].time_to_loss_ms.unwrap() as f64;
    assert!(
        entry_ms >= expected_ms - 1_000.0 && entry_ms <= expected_ms + 31_000.0,
        "{entry_ms} ms against {expected_ms} ms"
    );

    // The same volume scheduled inactive, and one active only after the horizon, give no alert.
    for schedule in [
        SuaSchedule::Inactive,
        SuaSchedule::Window {
            start_ms: 5_000 + 1_300_000,
            end_ms: 5_000 + 1_400_000,
        },
    ] {
        let mut engine = runtime();
        regional_set_sua_volumes(&mut engine, vec![volume(schedule)]).unwrap();
        let frames = run(&mut engine, &[flight], 5);
        let cycle = cycle_frame(&frames);
        assert!(row(cycle, flight.address).alerts.is_empty());
        assert_eq!(
            cycle.sua_inactive,
            u32::from(schedule == SuaSchedule::Inactive)
        );
        assert_eq!(cycle.sua_refused, Default::default());
    }

    // A window that holds the whole horizon finds the same entry as a continuous volume.
    let mut engine = runtime();
    regional_set_sua_volumes(
        &mut engine,
        vec![volume(SuaSchedule::Window {
            start_ms: 0,
            end_ms: 2_000_000,
        })],
    )
    .unwrap();
    let frames = run(&mut engine, &[flight], 5);
    let windowed = &row(cycle_frame(&frames), flight.address).alerts;
    assert_eq!(windowed.len(), 1);
    assert_eq!(windowed[0].time_to_loss_ms, alerts[0].time_to_loss_ms);

    // An unknown schedule is neither active nor inactive: the entry is listed, marked unknown,
    // with its time, and counted.
    let mut engine = runtime();
    regional_set_sua_volumes(&mut engine, vec![volume(SuaSchedule::Unknown)]).unwrap();
    let frames = run(&mut engine, &[flight], 5);
    let cycle = cycle_frame(&frames);
    let unknown = &row(cycle, flight.address).alerts;
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].status, AlertStatus::ScheduleUnknown);
    assert_eq!(unknown[0].time_to_loss_ms, alerts[0].time_to_loss_ms);
    assert!(matches!(
        &unknown[0].target,
        ProbeTarget::Airspace { designation, .. } if designation == "R-TEST"
    ));
    assert_eq!(cycle.sua_refused.unknown_schedule, 1);
}

// REQ: OA-REG-073
#[test]
fn volumes_are_bounded_and_a_refused_set_leaves_the_held_volumes() {
    let mut engine = runtime();
    let full: Vec<_> = (0..MAX_PROBE_SUA_VOLUMES)
        .map(|_| volume(SuaSchedule::Continuous))
        .collect();
    regional_set_sua_volumes(&mut engine, full).unwrap();
    let over: Vec<_> = (0..=MAX_PROBE_SUA_VOLUMES)
        .map(|_| volume(SuaSchedule::Inactive))
        .collect();
    assert!(regional_set_sua_volumes(&mut engine, over)
        .unwrap_err()
        .contains("exceed"));
    let frames = run(&mut engine, &[east_flight(1, 41.0, -87.0)], 5);
    let cycle = cycle_frame(&frames);
    assert_eq!(
        (cycle.sua_volumes, cycle.sua_inactive),
        (u32::try_from(MAX_PROBE_SUA_VOLUMES).unwrap(), 0)
    );
    assert_eq!(row(cycle, 0xabc101).alerts.len(), MAX_PROBE_SUA_VOLUMES);
}

// REQ: OA-REG-073
#[test]
fn an_unprobeable_flight_is_counted_with_its_reason_and_listed() {
    let ok = east_flight(1, 41.0, -87.0);
    let no_route = Spec {
        route: None,
        cursor: None,
        ..east_flight(2, 41.2, -87.0)
    };
    let no_cursor = Spec {
        cursor: None,
        ..east_flight(3, 41.4, -87.0)
    };
    let mut engine = runtime();
    let frames = run(&mut engine, &[ok, no_route, no_cursor], 5);
    let cycle = cycle_frame(&frames);
    assert_eq!((cycle.active_flights, cycle.probed_flights), (3, 1));
    assert_eq!(cycle.not_probed.route_not_resolved, 1);
    assert_eq!(cycle.not_probed.no_trajectory, 1);
    assert_eq!(cycle.not_probed.over_capacity, 0);
    assert_eq!(cycle.aircraft.len(), 3, "every active flight keeps a row");
    assert_eq!(row(cycle, ok.address).not_probed, None);
    assert_eq!(
        row(cycle, no_route.address).not_probed,
        Some(NotProbed::RouteNotResolved)
    );
    assert_eq!(
        row(cycle, no_cursor.address).not_probed,
        Some(NotProbed::NoTrajectory)
    );
    assert_eq!(
        cycle.pairs_probed, 0,
        "a single probeable flight has no pair"
    );
}

// REQ: OA-REG-073
#[test]
fn the_cycle_is_deterministic_and_repeats_on_the_next_cycle() {
    let specs = [
        east_flight(1, 41.0, -87.0),
        west_flight(2, 41.0, -85.0),
        Spec {
            route: None,
            cursor: None,
            ..east_flight(3, 41.3, -87.0)
        },
    ];
    let first = run(&mut runtime(), &specs, 10);
    let second = run(&mut runtime(), &specs, 10);
    let cycles = |frames: &[RegionalFrame]| -> Vec<Option<ProbeCycle>> {
        frames.iter().map(|f| f.conflict_probe.clone()).collect()
    };
    assert_eq!(cycles(&first), cycles(&second));
    let (c5, c10) = (
        first[4].conflict_probe.as_ref().unwrap(),
        first[9].conflict_probe.as_ref().unwrap(),
    );
    assert_eq!(c5.aircraft.len(), c10.aircraft.len());
    // Five seconds later the same pair is five seconds closer.
    let time = |cycle: &ProbeCycle| row(cycle, 0xabc101).alerts[0].time_to_loss_ms.unwrap();
    let drift = time(c5) - time(c10);
    assert!((4_000..6_000).contains(&drift), "{drift} ms");
}

// The runtime matches a flight view to a track only for an active or departed plan, so a
// proposed plan is not an active flight and has no row.
// REQ: OA-REG-073
#[test]
fn a_proposed_plan_is_not_an_active_flight() {
    let active = east_flight(1, 41.0, -87.0);
    let proposed = Spec {
        plan_state: 1,
        ..east_flight(2, 41.6, -87.0)
    };
    let mut engine = runtime();
    let frames = run(&mut engine, &[active, proposed], 5);
    let cycle = cycle_frame(&frames);
    assert_eq!((cycle.active_flights, cycle.probed_flights), (1, 1));
    assert_eq!(cycle.aircraft.len(), 1);
    assert_eq!(cycle.aircraft[0].key.aircraft_address, active.address);
}

// A pair alert that comes before an airspace entry is listed first, whichever was found first.
// REQ: OA-ENC-023, OA-REG-073
#[test]
fn a_flights_alerts_are_listed_soonest_first() {
    let a = east_flight(1, 41.0, -87.0);
    let b = west_flight(2, 41.0, -85.0);
    // Active only for the window that holds the eastbound flight's later arrival.
    let ring = [
        (409_000_000, -860_000_000),
        (409_000_000, -858_000_000),
        (411_000_000, -858_000_000),
        (411_000_000, -860_000_000),
    ];
    let rings: [&[(i32, i32)]; 1] = [&ring];
    let far = SuaVolume {
        area: build_area_e7(&rings, 0.0).unwrap(),
        schedule: SuaSchedule::Window {
            start_ms: 0,
            end_ms: 2_000_000,
        },
        ..volume(SuaSchedule::Continuous)
    };
    let mut engine = runtime();
    regional_set_sua_volumes(&mut engine, vec![far]).unwrap();
    let frames = run(&mut engine, &[a, b], 5);
    let cycle = cycle_frame(&frames);
    let alerts = &row(cycle, a.address).alerts;
    assert_eq!(alerts.len(), 2);
    assert!(matches!(alerts[0].target, ProbeTarget::Aircraft(_)));
    assert!(matches!(alerts[1].target, ProbeTarget::Airspace { .. }));
    assert!(alerts[0].time_to_loss_ms < alerts[1].time_to_loss_ms);
}

/// A runtime whose model holds one special-use boundary the probe cannot load (incomplete).
fn runtime_with_unloadable_sua() -> RegionalRuntime {
    use oa_airspace::core::model as md;
    let mut model = synthetic_model().unwrap();
    let name = md::StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
    model.strings.text.push_str("R9999");
    model
        .strings
        .offsets
        .push(u32::try_from(model.strings.text.len()).unwrap());
    let first = u32::try_from(model.segments.via.len()).unwrap();
    for (lat, lon) in [(409_000_000, -866_000_000), (411_000_000, -865_000_000)] {
        model.segments.via.push(md::via::GEODESIC);
        model.segments.lat.push(lat);
        model.segments.lon.push(lon);
        model.segments.arc_lat.push(md::POS_NONE);
        model.segments.arc_lon.push(md::POS_NONE);
        model.segments.radius_m.push(0);
        model.segments.bearing_cdeg.push(md::NONE_U16);
    }
    let b = &mut model.boundaries;
    b.source.push(md::boundary_source::CIFP_UR);
    b.stratum.push(md::stratum::SUA_RESTRICTED);
    b.edge_interp.push(0);
    b.multiple.push(0);
    b.facility.push(name);
    b.name.push(md::StrIx::NONE);
    b.floor_ft.push(0);
    b.ceiling_ft.push(5_000);
    b.vertices.push(md::Span {
        start: md::VertexIx::new(0),
        len: 0,
    });
    b.segs.push(md::Span {
        start: md::SegIx::new(first),
        len: 2,
    });
    md::bit_push(&mut b.floor_agl, false);
    md::bit_push(&mut b.ceiling_agl, false);
    b.time_code.push(md::time_code::UNKNOWN);
    b.level.push(md::level::LOW);
    md::bit_push(&mut b.incomplete, true);
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -860000000,
            range_nm: 180.0,
        },
    )
    .unwrap()
}

fn banner_notices(frame: &RegionalFrame) -> Vec<&str> {
    frame
        .surveillance
        .warnings
        .iter()
        .map(String::as_str)
        .filter(|text| text.starts_with("PROBE"))
        .collect()
}

// A degraded probe cycle reaches the safety banner text, on the cycle frame and the frames after it
// until a complete cycle; a complete cycle shows no notice.
// REQ: OA-REG-073
#[test]
fn a_degraded_probe_cycle_reaches_the_safety_banner_text() {
    // Ten flights that pass the prefilter make 45 pairs. With the budget lowered to five of the
    // least-cost pairs (41 samples each) at most five are evaluated and the rest are deferred.
    let specs: Vec<Spec> = (0..10)
        .map(|index| east_flight(index + 1, 41.0 + 0.0004 * index as f64, -87.0))
        .collect();
    let mut engine = runtime();
    regional_set_probe_solve_budget(&mut engine, 5 * 41).unwrap();
    let frames = run(&mut engine, &specs, 7);
    let cycle = frames[4].conflict_probe.as_ref().expect("a cycle frame");
    assert_eq!(
        cycle.pairs_probed + cycle.pairs_refused + cycle.pairs_deferred,
        45
    );
    assert!(cycle.pairs_deferred >= 40);
    assert_eq!(
        cycle.state,
        ProbeState::Degraded {
            shortfall: cycle.pairs_deferred + cycle.pairs_refused
        }
    );
    // Every flight with a deferred pair says so on its row.
    assert!(cycle.aircraft.iter().any(|row| row
        .alerts
        .iter()
        .any(|alert| alert.status == AlertStatus::NotEvaluated)));
    assert!(banner_notices(&frames[3]).is_empty());
    let notice = format!(
        "PROBE DEGRADED: {} PAIRS NOT EVALUATED",
        cycle.pairs_deferred + cycle.pairs_refused
    );
    assert_eq!(banner_notices(&frames[4]), vec![notice.as_str()]);
    // The notice stays on the frames after the cycle, which the next cycle refreshes.
    assert_eq!(banner_notices(&frames[5]), vec![notice.as_str()]);
    assert_ne!(
        frames[3].surveillance.frame_sha256,
        frames[4].surveillance.frame_sha256
    );
    // The built-in budget holds all of these pairs: a complete cycle, no notice. A budget raised
    // past the built-in limit is held to it.
    let mut engine = runtime();
    regional_set_probe_solve_budget(&mut engine, usize::MAX).unwrap();
    let frames = run(&mut engine, &specs[..3], 5);
    let cycle = cycle_frame(&frames);
    assert_eq!(
        (cycle.pairs_deferred, cycle.state),
        (0, ProbeState::Complete)
    );
    assert!(banner_notices(&frames[4]).is_empty());
}

// A special-use volume the session could not load is counted and shown on the safety banner from the first
// frame, with or without a degraded cycle.
// REQ: OA-REG-073
#[test]
fn an_unloaded_special_use_volume_reaches_the_safety_banner_text() {
    let mut engine = runtime_with_unloadable_sua();
    let frames = run(&mut engine, &[east_flight(1, 41.0, -87.0)], 5);
    let cycle = cycle_frame(&frames);
    assert_eq!(
        cycle.sua_not_loaded,
        SuaNotLoaded {
            over_capacity: 0,
            no_outline: 1
        }
    );
    assert_eq!(cycle.sua_volumes, 0);
    assert_eq!(
        banner_notices(&frames[0]),
        vec!["PROBE: SUA NOT LOADED (1)"]
    );
    assert_eq!(
        banner_notices(&frames[4]),
        vec!["PROBE: SUA NOT LOADED (1)"]
    );
    // Supplying volumes ends the unloaded state and its notice.
    let mut engine = runtime_with_unloadable_sua();
    regional_set_sua_volumes(&mut engine, vec![volume(SuaSchedule::Inactive)]).unwrap();
    let frames = run(&mut engine, &[east_flight(1, 41.0, -87.0)], 5);
    assert!(banner_notices(&frames[4]).is_empty());
}

/// The synthetic adaptation with one part-time restricted area `R-100` in two volumes: the square the
/// flights above cross, 9,000 to 11,000 ft, and the band above it with two corners and no complete
/// outline.
fn runtime_with_part_time_area() -> RegionalRuntime {
    use oa_airspace::core::model as md;
    let mut model = synthetic_model().unwrap();
    let name = md::StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
    model.strings.text.push_str("100");
    model
        .strings
        .offsets
        .push(u32::try_from(model.strings.text.len()).unwrap());
    let corners: [&[(i32, i32)]; 2] = [
        &[
            (409_000_000, -865_000_000),
            (409_000_000, -863_000_000),
            (411_000_000, -863_000_000),
            (411_000_000, -865_000_000),
        ],
        &[(409_000_000, -866_000_000), (411_000_000, -865_000_000)],
    ];
    for (index, ring) in corners.iter().enumerate() {
        // The volumes share a designation and differ by name, so their keys are distinct.
        let volume_name = md::StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
        model.strings.text.push_str(&format!("VOLUME {index}"));
        model
            .strings
            .offsets
            .push(u32::try_from(model.strings.text.len()).unwrap());
        let first = u32::try_from(model.segments.via.len()).unwrap();
        for (lat, lon) in *ring {
            model.segments.via.push(md::via::GEODESIC);
            model.segments.lat.push(*lat);
            model.segments.lon.push(*lon);
            model.segments.arc_lat.push(md::POS_NONE);
            model.segments.arc_lon.push(md::POS_NONE);
            model.segments.radius_m.push(0);
            model.segments.bearing_cdeg.push(md::NONE_U16);
        }
        let b = &mut model.boundaries;
        b.source.push(md::boundary_source::CIFP_UR);
        b.stratum.push(md::stratum::SUA_RESTRICTED);
        b.edge_interp.push(0);
        b.multiple.push(0);
        b.facility.push(name);
        b.name.push(volume_name);
        // The rows are in key order: the second volume is the next band up.
        b.floor_ft
            .push(9_000 + 2_000 * i32::try_from(index).unwrap());
        b.ceiling_ft
            .push(11_000 + 2_000 * i32::try_from(index).unwrap());
        b.vertices.push(md::Span {
            start: md::VertexIx::new(0),
            len: 0,
        });
        b.segs.push(md::Span {
            start: md::SegIx::new(first),
            len: u32::try_from(ring.len()).unwrap(),
        });
        md::bit_push(&mut b.floor_agl, false);
        md::bit_push(&mut b.ceiling_agl, false);
        b.time_code.push(md::time_code::PART_TIME);
        b.level.push(md::level::LOW);
        md::bit_push(&mut b.incomplete, index == 1);
    }
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -860000000,
            range_nm: 180.0,
        },
    )
    .unwrap()
}

// Derivation: the controller's status for an area is the probe's schedule for its volumes. A
// part-time area is unknown at the start, so the flight's entry is reported as schedule unknown
// and no volume is listed as judged active; ACTIVE lists the volume as judged active on the
// controller's word and the entry becomes a prediction; INACTIVE removes the volume from the
// probe, counts it inactive and gives the flight no alert. The command's receipt says the area
// has one volume with no outline, which is the volume the probe could not load.
// REQ: OA-DSP-136, OA-REG-073
#[test]
fn the_controllers_status_for_an_area_is_the_probes_schedule_and_the_probe_says_why() {
    use oa_regional_session::alert_control::AlertControlAudit;
    use oa_regional_session::probe_cycle::SuaJudgedActive;
    use oa_regional_session::runtime::{
        regional_enable_sua, regional_set_entry_audit, regional_sua,
    };
    use oa_regional_session::sua::{
        parse_file, parse_id, receipt_line, SuaCommand, SuaRequest, SuaStatus,
    };

    let dir = std::env::temp_dir().join(format!("oa-sua-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let flight = east_flight(1, 41.0, -87.0);
    let mut engine = runtime_with_part_time_area();
    regional_enable_sua(&mut engine, &parse_file(b"ALL\n").unwrap()).unwrap();
    regional_set_entry_audit(
        &mut engine,
        AlertControlAudit {
            audit_log: dir.join("entry-audit.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_regional_session::entry_audit::local_unit_registry().unwrap(),
        },
    );
    let mut feed = Feed::new(&[flight]);
    let mut second = 0;
    let mut advance = |engine: &mut RegionalRuntime, frames: i64| {
        let mut last = None;
        for _ in 0..frames {
            second += 1;
            last = Some(regional_step(engine, &feed.batch(second)).unwrap());
        }
        last.unwrap()
    };
    let command = |status| SuaCommand {
        principal: 1,
        time_ns: 100 * SECOND,
        request: SuaRequest {
            id: parse_id("R-100").unwrap(),
            status,
        },
    };

    // At the start the area is unknown: the entry is reported, marked schedule unknown.
    let frame = advance(&mut engine, 5);
    let cycle = frame.conflict_probe.as_ref().expect("a probe cycle");
    assert_eq!((cycle.sua_volumes, cycle.sua_inactive), (1, 0));
    assert_eq!(cycle.sua_not_loaded.no_outline, 1);
    assert!(cycle.sua_active.is_empty());
    let alerts = &row(cycle, flight.address).alerts;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].status, AlertStatus::ScheduleUnknown);

    // The controller sets it active: the receipt names the volume with no outline.
    let receipt = regional_sua(&mut engine, &command(SuaStatus::Active)).unwrap();
    assert_eq!(receipt.volumes_left_out, 1);
    assert_eq!(
        receipt_line(1, &receipt),
        "SUA UNIT 1 R-100 ACTIVE (WAS UNKNOWN) AUDIT 1 NO OUTLINE 1"
    );
    let frame = advance(&mut engine, 5);
    let cycle = frame.conflict_probe.as_ref().expect("a probe cycle");
    assert_eq!(
        cycle.sua_active,
        [SuaJudgedActive {
            designation: "100".into(),
            basis: SuaBasis::Controller
        }]
    );
    let alerts = &row(cycle, flight.address).alerts;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].status, AlertStatus::Predicted);

    // The controller sets it inactive: the volume is not probed and the flight has no alert.
    regional_sua(&mut engine, &command(SuaStatus::Inactive)).unwrap();
    let frame = advance(&mut engine, 5);
    let cycle = frame.conflict_probe.as_ref().expect("a probe cycle");
    assert!(cycle.sua_active.is_empty());
    assert_eq!(cycle.sua_inactive, 1);
    assert!(row(cycle, flight.address).alerts.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
