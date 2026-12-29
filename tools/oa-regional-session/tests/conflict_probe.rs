//! The conflict-probe cycle and aircraft list the regional session publishes (A8, OA-REG-073).
//! The separation values are the probe's development values, not facility minima.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_airspace::core::geom::build_area_e7;
use oa_flight::trajectory::{great_circle_m, Place};
use oa_regional_input::test_texts::parse as parse_event_line;
use oa_regional_session::cli::synthetic_model;
use oa_regional_session::probe_cycle::{
    AglLimits, AlertStatus, NotProbed, ProbeAircraft, ProbeCycle, ProbeState, ProbeTarget,
    SuaBasis, SuaListState, SuaNotLoaded, SuaSchedule, SuaVolume, MAX_PROBE_SUA_VOLUMES,
    PROBE_CYCLE_FRAMES, PROBE_DEVELOPMENT_HORIZONTAL_M, PROBE_DEVELOPMENT_VERTICAL_FT,
};
use oa_regional_session::runtime::{
    regional_new, regional_new_with_ca_preset_and_profile, regional_set_probe_solve_budget,
    regional_set_sua_volumes, regional_step, RegionalFrame, RegionalRuntime,
    DEFAULT_REGIONAL_RUN_PROFILE,
};
use oa_regional_session::surveillance::{ObservedTrack, SurveillanceConfig};
use oa_regional_session::{NormalizedEvent, ReceiptBatch};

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
    /// Altitude at the start and climb rate, feet and feet per minute, and the assigned altitude.
    altitude_ft: i64,
    climb_fpm: i64,
    assigned_ft: i64,
    /// Its plan states an equipment suffix with no RVSM.
    no_rvsm: bool,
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
        altitude_ft: 10_000,
        climb_fpm: 0,
        assigned_ft: 12_000,
        no_rvsm: false,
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
    /// Addresses whose aircraft report on the ground in every frame.
    ground: Vec<u32>,
    surveillance_sequence: u64,
    flight_sequence: u64,
    route_sequence: u64,
}

impl Feed {
    fn new(specs: &[Spec]) -> Self {
        Self {
            specs: specs.to_vec(),
            ground: Vec::new(),
            surveillance_sequence: 0,
            flight_sequence: 0,
            route_sequence: 0,
        }
    }

    fn event(t: i64, sequence: u64, source: &str, spec: &Spec, body: &str) -> NormalizedEvent {
        Self::event_from(t, t, sequence, source, spec, body)
    }

    /// A row received at `receipt` and stamped `source_ns` by its source.
    fn event_from(
        receipt: i64,
        source_ns: i64,
        sequence: u64,
        source: &str,
        spec: &Spec,
        body: &str,
    ) -> NormalizedEvent {
        let gufi = if source == "SURVEILLANCE" {
            0
        } else {
            spec.number
        };
        parse_event_line(&format!(
            "v1\t{receipt}\t{source_ns}\t{sequence}\t{source}\t{gufi:032X}\t{:06X}\tZAU1\t{body}",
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
            // The ground report is stamped after the position of its aircraft: at an equal source
            // time the two resolve to an unknown ground state.
            let grounded = self.ground.contains(&spec.address);
            tracks.push(Self::event_from(
                t,
                if grounded { t - SECOND / 10 } else { t },
                self.surveillance_sequence,
                "SURVEILLANCE",
                &spec,
                &format!(
                    "POS\t{lat}\t{lon}\t{}\t{}\t0\t{}\tCALLSIGN\t{}",
                    spec.altitude_ft + spec.climb_fpm * (second - 1) / 60,
                    (spec.east_mps * 1000.0) as i64,
                    spec.climb_fpm,
                    callsign(&spec)
                ),
            ));
            if grounded {
                self.surveillance_sequence += 1;
                tracks.push(Self::event(
                    t,
                    self.surveillance_sequence,
                    "SURVEILLANCE",
                    &spec,
                    "GROUND",
                ));
            }
            if second != 1 {
                continue;
            }
            let plan = plan(&spec);
            for body in [
                format!("FLIGHT\tPLAN\t{plan}\t{}", spec.plan_state),
                "FLIGHT\tADDRESS".into(),
                format!("FLIGHT\tIDENTITY_PARTIAL\t{}\t-\t-", callsign(&spec)),
                format!("FLIGHT\tASSIGNED\t{}", spec.assigned_ft),
                "FLIGHT\tOWNER\tSECTOR1".into(),
            ] {
                self.flight_sequence += 1;
                plans.push(Self::event(t, self.flight_sequence, "FLIGHT", &spec, &body));
            }
            if spec.no_rvsm {
                self.flight_sequence += 1;
                let body = "FLIGHT\tRVSM\t0";
                plans.push(Self::event(t, self.flight_sequence, "FLIGHT", &spec, body));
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
            route_text: oa_regional_input::test_texts::all(),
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
        agl: AglLimits::default(),
        schedule,
        sua_id: None,
        controller: None,
    }
}

// A flight whose aircraft reports on the ground has no trajectory to probe: it is not probed, the
// flight that would have met it has no alert, and the same flight in the air does (OA-CA-079).
// REQ: OA-CA-079
#[test]
fn a_flight_whose_aircraft_reports_on_the_ground_is_not_probed_and_gives_no_alert() {
    let a = east_flight(1, 41.0, -87.0);
    let b = west_flight(2, 41.0, -85.0);
    let mut engine = runtime();
    let frames = run(&mut engine, &[a, b], 5);
    let cycle = cycle_frame(&frames);
    assert_eq!((cycle.active_flights, cycle.probed_flights), (2, 2));
    assert_eq!(cycle.on_ground, 0);
    assert_eq!(row(cycle, a.address).alerts.len(), 1);

    let mut engine = runtime();
    let mut feed = Feed::new(&[a, b]);
    feed.ground.push(b.address);
    let frames: Vec<RegionalFrame> = (1..=5)
        .map(|second| regional_step(&mut engine, &feed.batch(second)).unwrap())
        .collect();
    let cycle = cycle_frame(&frames);
    assert_eq!((cycle.active_flights, cycle.probed_flights), (1, 1));
    assert_eq!(cycle.on_ground, 1);
    assert_eq!(cycle.pairs_probed, 0);
    assert!(cycle.aircraft.iter().all(|row| row.alerts.is_empty()));
    assert!(cycle
        .aircraft
        .iter()
        .all(|row| row.key.aircraft_address != b.address));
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
    // The limit is the fixed value widened by the two tracks' radii at this cycle, as the probe
    // read them (OA-REG-073); the fixed limit alone gives the latest the alert can be.
    let limit_m = PROBE_DEVELOPMENT_HORIZONTAL_M
        + f64::from(ta.r95_mm) / 1000.0
        + f64::from(tb.r95_mm) / 1000.0;
    assert!(ta.r95_mm > 0 && tb.r95_mm > 0);
    let expected_ms = (gap_m - limit_m) / closing_mps * 1000.0;
    let fixed_limit_ms = (gap_m - PROBE_DEVELOPMENT_HORIZONTAL_M) / closing_mps * 1000.0;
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
        assert!(alert.time_to_loss_ms.unwrap() as f64 <= fixed_limit_ms);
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

/// A runtime on an issued conflict-alert preset: 5 NM and 1,000 ft everywhere, and 2,000 ft from
/// `floor_ft` up when it is given.
fn runtime_on_preset(floor_ft: Option<i32>) -> RegionalRuntime {
    let world = "box,-900000000,900000000,-1800000000,1800000000";
    let upper = floor_ft.map_or(String::new(), |floor| {
        format!("volume={world},{floor},60000,9260,2000\n")
    });
    let preset = format!(
        "OACA-PRESET-1\nfacility=ZAU\ndefault={world},-2000,60000,9260,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n{upper}"
    );
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    regional_new_with_ca_preset_and_profile(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -860000000,
            range_nm: 180.0,
        },
        DEFAULT_REGIONAL_RUN_PROFILE,
        preset.as_bytes(),
    )
    .unwrap()
}

// Two flights head-on on one airway pass over each other about 14 minutes ahead. The vertical
// minimum they are judged by is the preset's: 2,000 ft while either is in the upper volume, from
// the floor the preset gives, and 1,000 ft below it. The two that climb at 200 ft/min start under
// the floor and are 2,600 ft higher when they pass. These reports state no quality, so both tracks
// are uncertain and each adds conflict alert's 100 ft: 2,100 ft apart is inside 2,200 and 2,300 is not.
// REQ: OA-REG-073
#[test]
fn flights_in_the_presets_upper_volume_are_judged_at_its_vertical_minimum() {
    let upper = Some(41_300);
    let mut wrong = Vec::new();
    for (floor_ft, altitudes_ft, climb_fpm, in_loss) in [
        (upper, [42_000, 43_500], 0, true),
        (upper, [43_500, 42_000], 0, true),
        (upper, [40_300, 41_500], 0, true),
        (upper, [39_000, 40_500], 200, true),
        (upper, [42_000, 44_100], 0, true),
        (upper, [42_000, 44_300], 0, false),
        (upper, [39_000, 40_500], 0, false),
        (Some(38_500), [37_300, 38_800], 0, true),
        (Some(45_000), [42_000, 43_500], 0, false),
        (None, [42_000, 43_500], 0, false),
        (None, [42_000, 42_900], 0, true),
    ] {
        let at = |spec: Spec, altitude_ft: i64| Spec {
            altitude_ft,
            climb_fpm,
            assigned_ft: 45_000,
            ..spec
        };
        let a = at(east_flight(1, 41.0, -87.0), altitudes_ft[0]);
        let b = at(west_flight(2, 41.0, -85.0), altitudes_ft[1]);
        let frames = run(&mut runtime_on_preset(floor_ft), &[a, b], 5);
        let cycle = cycle_frame(&frames);
        assert_eq!(cycle.probed_flights, 2);
        assert_eq!(cycle.state, ProbeState::Complete);
        let found = [(a, b), (b, a)].map(|(this, other)| {
            row(cycle, this.address).alerts.iter().any(|alert| {
                alert.status == AlertStatus::Predicted
                    && alert.min_horizontal_m.unwrap() < 1_000.0
                    && matches!(&alert.target, ProbeTarget::Aircraft(key) if key.aircraft_address == other.address)
            })
        });
        if found != [in_loss; 2] {
            wrong.push((floor_ft, altitudes_ft, climb_fpm, in_loss, found));
        }
    }
    assert!(wrong.is_empty(), "not judged as expected: {wrong:?}");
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
    // The tracker is warmed up to frames 55 and 60 so the radius change between the two cycles is
    // small, about 2 m, which is about 0.02 s of drift at the pair's closing speed. The radius
    // is converging, never growing, between them. The test is of determinism and repetition.
    const WARM_FRAMES: i64 = 60;
    let first = run(&mut runtime(), &specs, WARM_FRAMES);
    let second = run(&mut runtime(), &specs, WARM_FRAMES);
    let cycles = |frames: &[RegionalFrame]| -> Vec<Option<ProbeCycle>> {
        frames.iter().map(|f| f.conflict_probe.clone()).collect()
    };
    assert_eq!(cycles(&first), cycles(&second));
    let (last, earlier) = (WARM_FRAMES as usize - 1, WARM_FRAMES as usize - 6);
    let (c5, c10) = (
        first[earlier].conflict_probe.as_ref().unwrap(),
        first[last].conflict_probe.as_ref().unwrap(),
    );
    assert_eq!(c5.aircraft.len(), c10.aircraft.len());
    for address in [0xabc101, 0xabc102] {
        let (then, now) = (
            track(&first[earlier], address).r95_mm,
            track(&first[last], address).r95_mm,
        );
        assert!(now <= then, "{then} mm then, {now} mm now");
    }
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
        "PROBE DEGRADED - REPORT TO TECHNICIAN: {} PAIRS NOT EVALUATED",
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
        vec!["PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (1)"]
    );
    assert_eq!(
        banner_notices(&frames[4]),
        vec!["PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (1)"]
    );
    // Supplying volumes ends the unloaded state and its notice.
    let mut engine = runtime_with_unloadable_sua();
    regional_set_sua_volumes(&mut engine, vec![volume(SuaSchedule::Inactive)]).unwrap();
    let frames = run(&mut engine, &[east_flight(1, 41.0, -87.0)], 5);
    assert!(banner_notices(&frames[4]).is_empty());
}

/// The synthetic adaptation with one restricted area `R-100` in two volumes, the first the square
/// the flights above cross, 9,000 to 11,000 ft, the second the band above it. `codes` are the
/// volumes' time codes; `incomplete` marks a volume with two corners and no complete outline.
fn runtime_with_area(codes: [u8; 2], incomplete: [bool; 2]) -> RegionalRuntime {
    use oa_airspace::core::model as md;
    let mut model = synthetic_model().unwrap();
    let name = md::StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
    model.strings.text.push_str("100");
    model
        .strings
        .offsets
        .push(u32::try_from(model.strings.text.len()).unwrap());
    let square: &[(i32, i32)] = &[
        (409_000_000, -865_000_000),
        (409_000_000, -863_000_000),
        (411_000_000, -863_000_000),
        (411_000_000, -865_000_000),
    ];
    let two: &[(i32, i32)] = &[(409_000_000, -866_000_000), (411_000_000, -865_000_000)];
    for index in 0..2 {
        let ring = if incomplete[index] { two } else { square };
        // The volumes share a designation and differ by name, so their keys are distinct.
        let volume_name = md::StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
        model.strings.text.push_str(&format!("VOLUME {index}"));
        model
            .strings
            .offsets
            .push(u32::try_from(model.strings.text.len()).unwrap());
        let first = u32::try_from(model.segments.via.len()).unwrap();
        for (lat, lon) in ring {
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
        let up = 2_000 * i32::try_from(index).unwrap();
        b.floor_ft.push(9_000 + up);
        b.ceiling_ft.push(11_000 + up);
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
        b.time_code.push(codes[index]);
        b.level.push(md::level::LOW);
        md::bit_push(&mut b.incomplete, incomplete[index]);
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

const PART_TIME: u8 = oa_airspace::core::model::time_code::PART_TIME;
const CONTINUOUS: u8 = oa_airspace::core::model::time_code::CONTINUOUS;

/// An engine for `runtime_with_area` with the area file text given, an entry audit in a fresh
/// directory, and one flight crossing the square. Returns the engine and the audit directory.
fn sua_engine(
    codes: [u8; 2],
    incomplete: [bool; 2],
    file: &[u8],
    tag: &str,
) -> (RegionalRuntime, std::path::PathBuf) {
    use oa_regional_session::alert_control::AlertControlAudit;
    use oa_regional_session::runtime::{regional_enable_sua, regional_set_entry_audit};
    let dir = std::env::temp_dir().join(format!("oa-sua-probe-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let mut engine = runtime_with_area(codes, incomplete);
    regional_enable_sua(
        &mut engine,
        &oa_regional_session::sua::parse_file(file).unwrap(),
    )
    .unwrap();
    regional_set_entry_audit(
        &mut engine,
        AlertControlAudit {
            audit_log: dir.join("entry-audit.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_regional_session::entry_audit::local_unit_registry().unwrap(),
        },
    );
    (engine, dir)
}

fn sua_command(
    status: oa_regional_session::sua::SuaStatus,
) -> oa_regional_session::sua::SuaCommand {
    use oa_regional_session::sua::{parse_id, SuaCommand, SuaRequest};
    SuaCommand {
        principal: 1,
        time_ns: 100 * SECOND,
        request: SuaRequest {
            id: parse_id("R-100").unwrap(),
            status,
        },
    }
}

/// What the last probe cycle listed, as (designation, volume order, state, basis, overrides).
fn listed(engine: &RegionalRuntime) -> Vec<(String, SuaListState, SuaBasis, bool)> {
    oa_regional_session::runtime::regional_sua_probe_list(engine)
        .into_iter()
        .map(|(name, l)| (name, l.state, l.basis, l.overrides_source))
        .collect()
}

// Derivation: the controller's status for an area is the probe's schedule for its volumes. A
// part-time area is unknown at the start, so the flight's entry is reported as schedule unknown
// and no volume is listed; ACTIVE lists the loaded volume as active on the controller's word and
// the entry becomes a prediction; INACTIVE removes the volume from the probe and lists it
// skipped. The receipt names the volume with no outline, the one probed, and (for inactive over
// a continuous source) the override.
// REQ: OA-DSP-136, OA-REG-073
#[test]
fn the_controllers_status_for_an_area_is_the_probes_schedule_and_the_probe_says_why() {
    use oa_regional_session::runtime::regional_sua;
    use oa_regional_session::sua::{receipt_line, SuaStatus};
    let flight = east_flight(1, 41.0, -87.0);
    let (mut engine, dir) = sua_engine([PART_TIME; 2], [false, true], b"ALL\n", "walk");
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
    // At the start the area is unknown: the entry is reported, marked schedule unknown.
    let frame = advance(&mut engine, 5);
    let cycle = frame.conflict_probe.as_ref().expect("a probe cycle");
    assert_eq!(
        (cycle.sua_volumes, cycle.sua_inactive, cycle.sua_active),
        (1, 0, 0)
    );
    assert_eq!(cycle.sua_not_loaded.no_outline, 1);
    assert!(listed(&engine).is_empty());
    let alerts = &row(cycle, flight.address).alerts;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].status, AlertStatus::ScheduleUnknown);

    // The controller sets it active: the receipt names the volume with no outline.
    let receipt = regional_sua(&mut engine, &sua_command(SuaStatus::Active)).unwrap();
    assert_eq!(
        (
            receipt.volumes_probed,
            receipt.volumes_left_out,
            receipt.volumes_without_area
        ),
        (1, 1, 0)
    );
    assert_eq!(
        receipt_line(1, &receipt),
        "SUA UNIT 1 R-100 ACTIVE (WAS UNKNOWN) AUDIT 1 NO OUTLINE 1 PROBED 1"
    );
    let frame = advance(&mut engine, 5);
    let cycle = frame.conflict_probe.as_ref().expect("a probe cycle");
    assert_eq!(
        listed(&engine),
        [(
            "100".to_string(),
            SuaListState::Active,
            SuaBasis::Controller,
            false
        )]
    );
    assert_eq!(cycle.sua_active, 1);
    let alerts = &row(cycle, flight.address).alerts;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].status, AlertStatus::Predicted);

    // The controller sets it inactive: the volume is not probed, is listed skipped (a part-time
    // source is not overridden), and the flight has no alert.
    let receipt = regional_sua(&mut engine, &sua_command(SuaStatus::Inactive)).unwrap();
    assert!(!receipt.overrides_source);
    let frame = advance(&mut engine, 5);
    let cycle = frame.conflict_probe.as_ref().expect("a probe cycle");
    assert_eq!(
        listed(&engine),
        [(
            "100".to_string(),
            SuaListState::Inactive,
            SuaBasis::Controller,
            false
        )]
    );
    assert_eq!(
        (cycle.sua_active, cycle.sua_inactive, cycle.sua_overrides),
        (0, 1, 0)
    );
    assert!(row(cycle, flight.address).alerts.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the area file sets a status only where it names one. With ALL (or a name and no
// status) a volume keeps the schedule its own time code gives, whatever the first volume of the
// area says: a continuous volume beside a part-time one is probed active on the source's word,
// the part-time one stays unknown, in either order of the two. A status named in the file
// applies to both volumes, on the controller's word.
// REQ: OA-DSP-136
#[test]
fn an_area_file_changes_only_the_schedules_it_names_a_status_for() {
    let flight = east_flight(1, 41.0, -87.0);
    for codes in [[CONTINUOUS, PART_TIME], [PART_TIME, CONTINUOUS]] {
        for (file, want) in [
            (
                &b"ALL\n"[..],
                vec![(SuaListState::Active, SuaBasis::Source)],
            ),
            (
                &b"R-100\n"[..],
                vec![(SuaListState::Active, SuaBasis::Source)],
            ),
            (
                &b"R-100 ACTIVE\n"[..],
                vec![
                    (SuaListState::Active, SuaBasis::Controller),
                    (SuaListState::Active, SuaBasis::Controller),
                ],
            ),
            (
                &b"R-100 INACTIVE\n"[..],
                vec![
                    (SuaListState::Inactive, SuaBasis::Controller),
                    (SuaListState::Inactive, SuaBasis::Controller),
                ],
            ),
            (&b"R-100 UNKNOWN\n"[..], vec![]),
        ] {
            let (mut engine, dir) = sua_engine(codes, [false, false], file, "file");
            let frames = run(&mut engine, &[flight], 5);
            assert!(frames[4].conflict_probe.is_some());
            let got: Vec<_> = listed(&engine)
                .into_iter()
                .map(|(_, s, b, _)| (s, b))
                .collect();
            assert_eq!(got, want, "{codes:?} {}", String::from_utf8_lossy(file));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

// Derivation: an inactive status over a volume the source says is continuous is marked on the
// receipt and in the list (OVERRIDES SOURCE) and counted; the banner counts the inactive areas
// every frame, with the other volume's schedule untouched. A command back to active clears it.
// REQ: OA-DSP-136
#[test]
fn an_inactive_status_over_a_continuous_source_is_marked_everywhere_it_shows() {
    use oa_regional_session::runtime::regional_sua;
    use oa_regional_session::sua::{receipt_line, SuaStatus};
    let flight = east_flight(1, 41.0, -87.0);
    let (mut engine, dir) = sua_engine([CONTINUOUS, PART_TIME], [false, false], b"ALL\n", "over");
    let frames = run(&mut engine, &[flight], 5);
    assert_eq!(frames[4].conflict_probe.as_ref().unwrap().sua_active, 1);
    let receipt = regional_sua(&mut engine, &sua_command(SuaStatus::Inactive)).unwrap();
    assert!(receipt.overrides_source);
    assert_eq!(
        receipt_line(1, &receipt),
        "SUA UNIT 1 R-100 INACTIVE (WAS ACTIVE) AUDIT 1 (OVERRIDES SOURCE)"
    );
    let mut feed = Feed::new(&[flight]);
    let mut last = None;
    for second in 6..=10 {
        last = Some(regional_step(&mut engine, &feed.batch(second)).unwrap());
    }
    let last = last.unwrap();
    // The standing banner line counts the areas held inactive (one area, two volumes).
    assert_eq!(banner_notices(&last), ["PROBE: SUA INACTIVE (1)"]);
    let cycle = last.conflict_probe.clone().unwrap();
    assert_eq!(
        (cycle.sua_active, cycle.sua_inactive, cycle.sua_overrides),
        (0, 2, 1)
    );
    // Both volumes take the status; only the continuous one is an override of its source.
    assert_eq!(
        listed(&engine),
        [
            (
                "100".to_string(),
                SuaListState::Inactive,
                SuaBasis::Controller,
                true
            ),
            (
                "100".to_string(),
                SuaListState::Inactive,
                SuaBasis::Controller,
                false
            ),
        ]
    );
    let receipt = regional_sua(&mut engine, &sua_command(SuaStatus::Active)).unwrap();
    assert!(!receipt.overrides_source);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: replacing the probe's volumes keeps the controller's statuses in force: the new
// volumes of the area take the status the file or a command set, and a volume with no area name
// is counted on the receipt of every command.
// REQ: OA-DSP-136
#[test]
fn replacing_the_volumes_keeps_the_controllers_statuses_and_counts_volumes_without_an_area() {
    use oa_regional_session::runtime::{regional_set_sua_volumes, regional_sua};
    use oa_regional_session::sua::{receipt_line, SuaStatus};
    let flight = east_flight(1, 41.0, -87.0);
    let (mut engine, dir) = sua_engine([PART_TIME; 2], [false, false], b"ALL\n", "replace");
    run(&mut engine, &[flight], 5);
    regional_sua(&mut engine, &sua_command(SuaStatus::Inactive)).unwrap();
    // The caller's volumes: one under the area's name with a continuous source, one with no area.
    let named = {
        let mut v = volume(SuaSchedule::Continuous);
        v.sua_id = Some(oa_regional_session::sua::parse_id("R-100").unwrap());
        v
    };
    regional_set_sua_volumes(&mut engine, vec![named, volume(SuaSchedule::Continuous)]).unwrap();
    let mut feed = Feed::new(&[flight]);
    let mut last = None;
    for second in 6..=10 {
        last = Some(regional_step(&mut engine, &feed.batch(second)).unwrap());
    }
    let cycle = last.unwrap().conflict_probe.unwrap();
    assert_eq!(
        (cycle.sua_volumes, cycle.sua_active, cycle.sua_inactive),
        (2, 1, 1)
    );
    assert_eq!(cycle.sua_overrides, 1);
    let receipt = regional_sua(&mut engine, &sua_command(SuaStatus::Active)).unwrap();
    assert_eq!(receipt.volumes_without_area, 1);
    assert_eq!(
        receipt_line(1, &receipt),
        "SUA UNIT 1 R-100 ACTIVE (WAS INACTIVE) AUDIT 2 NO OUTLINE 1 PROBED 1 NO AREA 1"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: an INACTIVE set at 100 s on a part-time area under `EXPIRE 1` expires at 160 s, on the
// first frame at or after it: that frame carries the console line asking the controller to enter
// the area again, the entry chain holds one SUA-V1 expiry record after the command's, the area is
// unknown again and the next frame says nothing more.
// REQ: OA-DSP-136
#[test]
fn an_inactive_expires_on_the_frame_at_its_time_and_is_recorded_on_the_chain() {
    use oa_regional_session::runtime::regional_sua;
    use oa_regional_session::sua::SuaStatus;
    let flight = east_flight(1, 41.0, -87.0);
    let (mut engine, dir) = sua_engine([PART_TIME; 2], [false, true], b"ALL\nEXPIRE 1\n", "expire");
    let mut feed = Feed::new(&[flight]);
    for second in 1..=5 {
        regional_step(&mut engine, &feed.batch(second)).unwrap();
    }
    regional_sua(&mut engine, &sua_command(SuaStatus::Inactive)).unwrap();
    let mut expired_at = Vec::new();
    for second in 6..=170 {
        let frame = regional_step(&mut engine, &feed.batch(second)).unwrap();
        if !frame.sua_expired.is_empty() {
            expired_at.push((second, frame.sua_expired));
        }
    }
    assert_eq!(
        expired_at,
        [(
            160,
            vec![
                "SUA R-100 INACTIVE EXPIRED, NOW UNKNOWN; ENTER SUA R-100 ACTIVE OR INACTIVE"
                    .to_owned()
            ]
        )]
    );
    let chain =
        String::from_utf8_lossy(&std::fs::read(dir.join("entry-audit.log")).unwrap()).into_owned();
    assert_eq!(chain.matches("request\tEXPIRE").count(), 1);
    assert_eq!(chain.matches("result\texpired").count(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: as above, but the chain's directory goes after the command is recorded, so the
// expiry at 160 s cannot be. The area is unknown again and the console line comes on that frame
// all the same, the record is counted as missing, and every step to 170 s is taken.
// REQ: OA-AUDIT-018, OA-DSP-136
#[test]
fn an_expiry_that_cannot_be_recorded_is_counted_and_the_session_goes_on() {
    use oa_regional_session::runtime::{regional_entries_unrecorded, regional_sua};
    use oa_regional_session::sua::SuaStatus;
    let flight = east_flight(1, 41.0, -87.0);
    let (mut engine, dir) = sua_engine(
        [PART_TIME; 2],
        [false, true],
        b"ALL\nEXPIRE 1\n",
        "expire-lost",
    );
    let mut feed = Feed::new(&[flight]);
    for second in 1..=5 {
        regional_step(&mut engine, &feed.batch(second)).unwrap();
    }
    regional_sua(&mut engine, &sua_command(SuaStatus::Inactive)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut expired_at = Vec::new();
    for second in 6..=170 {
        let frame = regional_step(&mut engine, &feed.batch(second)).unwrap();
        if !frame.sua_expired.is_empty() {
            expired_at.push(second);
        }
    }
    assert_eq!(expired_at, [160]);
    assert_eq!(regional_entries_unrecorded(&engine), 1);
}

// Derivation: the expiry is the engine's own change, so its record is given back as a success even
// when it is not queued: only the count tells. With no room in the outbox the frame of the expiry
// counts one, after the one the full outbox refused; with room it is queued at 160 s, nothing is
// missing, and the flush that loses it counts one and a flush that writes it none. The area is
// unknown again each time and no step fails.
// REQ: OA-AUDIT-018, OA-DSP-136, OA-REG-116
#[test]
fn an_expiry_of_a_deferred_session_is_counted_when_the_outbox_or_the_flush_loses_it() {
    use oa_display::interaction::{FlightIdentity, Intent};
    use oa_regional_session::entry_audit::{EntryRecord, EntryResult};
    use oa_regional_session::runtime::{
        regional_defer_entries, regional_entries_unrecorded, regional_flush_chain,
        regional_queue_entry, regional_sua,
    };
    use oa_regional_session::sua::SuaStatus;
    let filler = EntryRecord {
        actor_unit: 1,
        identity: FlightIdentity {
            gufi: [0; 16],
            aircraft_address: 1,
            centre: *b"ZAU\0",
            plan_id: *b"PLAN00000001",
        },
        intent: Intent::TakeHandoff(1),
        acted: None,
        prior: None,
        new_value: None,
        result: EntryResult::Expired,
        time_ns: 6_000_000_000,
        wall_ms: 1,
        monotonic_ns: 2,
    };
    for (name, full, lost) in [("full", true, 0), ("flush", false, 1), ("kept", false, 0)] {
        let flight = east_flight(1, 41.0, -87.0);
        let (mut engine, dir) = sua_engine(
            [PART_TIME; 2],
            [false, true],
            b"ALL\nEXPIRE 1\n",
            &format!("expire-deferred-{name}"),
        );
        let mut feed = Feed::new(&[flight]);
        for second in 1..=5 {
            regional_step(&mut engine, &feed.batch(second)).unwrap();
        }
        regional_sua(&mut engine, &sua_command(SuaStatus::Inactive)).unwrap();
        regional_defer_entries(&mut engine).unwrap();
        while full && regional_queue_entry(&mut engine, &filler).is_ok() {}
        let before = regional_entries_unrecorded(&engine);
        assert_eq!(before, u64::from(full), "{name}: the filler's own");
        let mut expired_at = Vec::new();
        for second in 6..=170 {
            let frame = regional_step(&mut engine, &feed.batch(second)).unwrap();
            if !frame.sua_expired.is_empty() {
                expired_at.push(second);
            }
        }
        assert_eq!(expired_at, [160], "{name}");
        assert_eq!(
            regional_entries_unrecorded(&engine),
            before + u64::from(full),
            "{name}"
        );
        if !full {
            regional_flush_chain(&mut engine, 1, lost).unwrap();
            assert_eq!(regional_entries_unrecorded(&engine), lost, "{name}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

// Head on at FL 310 and FL 325: clear by 1,000 ft, and in loss by 2,000 ft once the plan of one
// states that it is not approved for RVSM, in conflict alert and in the probe.
// REQ: OA-CA-008
#[test]
fn a_flight_not_approved_for_rvsm_alerts_1500_feet_from_another_above_fl290() {
    let at = |spec: Spec, altitude_ft: i64| Spec {
        altitude_ft,
        assigned_ft: altitude_ft,
        ..spec
    };
    let below = at(east_flight(1, 41.0, -86.15), 31_000);
    let above = at(west_flight(2, 41.0, -85.85), 32_500);
    for no_rvsm in [false, true] {
        let mut engine = runtime();
        let frames = run(&mut engine, &[below, Spec { no_rvsm, ..above }], 5);
        let open = &frames.last().unwrap().surveillance.ca_open;
        assert_eq!(!open.is_empty(), no_rvsm, "conflict alert: {open:?}");
        let alerts = &row(cycle_frame(&frames), below.address).alerts;
        let cycle = cycle_frame(&frames);
        assert_eq!(
            !alerts.is_empty(),
            no_rvsm,
            "probe: {:?} probed {} refused {} prefiltered {} by segments {}",
            row(cycle, below.address),
            cycle.pairs_probed,
            cycle.pairs_refused,
            cycle.pairs_prefiltered,
            cycle.pairs_prefiltered_by_segments
        );
    }
}

// The same pair, 25 km apart and closing at some 400 m/s: open by 5 s. When the plan of the flight that was
// not approved then states nothing of RVSM (an amendment with no suffix), its track keeps nothing of the
// first statement: at 20 s the two still close, 1,000 ft is the minimum again and the list shows no alert.
// REQ: OA-CA-008
#[test]
fn a_plan_that_no_longer_states_rvsm_takes_the_2000_feet_from_its_track() {
    let at = |spec: Spec, altitude_ft: i64| Spec {
        altitude_ft,
        assigned_ft: altitude_ft,
        ..spec
    };
    let below = at(east_flight(1, 41.0, -86.15), 31_000);
    let above = Spec {
        no_rvsm: true,
        ..at(west_flight(2, 41.0, -85.85), 32_500)
    };
    for amended in [false, true] {
        let mut engine = runtime();
        let mut feed = Feed::new(&[below, above]);
        let mut shown = Vec::new();
        for second in 1..=20 {
            let mut batch = feed.batch(second);
            if amended && second == 6 {
                feed.flight_sequence += 1;
                let (t, at) = (second * SECOND, feed.flight_sequence);
                let row = Feed::event(t, at, "FLIGHT", &above, "FLIGHT\tRVSM\t-");
                batch.events.push(row);
            }
            let frame = regional_step(&mut engine, &batch).unwrap();
            shown.push(!frame.surveillance.ca_open.is_empty());
        }
        assert!(shown[4], "{shown:?}");
        assert_eq!(shown[19], !amended, "{shown:?}");
    }
}

// Head on at one level, 1 km apart, so conflict alert opens at once; 54 s later they are past each
// other and 9.8 km apart. The probe predicts no loss from there, and conflict alert still holds the
// alert: each flight's probe answer says the pair is open, by name, and not clear.
// REQ: OA-REG-073
#[test]
fn a_pair_conflict_alert_only_holds_is_not_listed_as_open() {
    let (a, b) = (east_flight(1, 41.0, -86.001), west_flight(2, 41.0, -85.999));
    let mut engine = runtime();
    let frames = run(&mut engine, &[a, b], 55);
    let open = &frames[9].surveillance.ca_open;
    assert_eq!(open.len(), 1, "conflict alert: {open:?}");
    // The alert is held, and the alert list no longer shows it.
    let shown = &frames.last().unwrap().surveillance.ca_open;
    assert!(shown.is_empty(), "{shown:?}");
    let rows = &cycle_frame(&frames).aircraft;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|row| row.alerts.is_empty()), "{rows:?}");
}
