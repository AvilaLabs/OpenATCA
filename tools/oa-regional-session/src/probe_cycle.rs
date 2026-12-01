//! Conflict-probe cycle over the active flight table (shell, A8; OA-REG-060).
//!
//! The session runs this on a fixed cycle: every `PROBE_CYCLE_FRAMES` frames, which at the
//! session's one-second frame cadence is one cycle per 4.8-second sensor scan period, rounded up
//! to whole frames. The cycle is keyed to the frame sequence, never to a clock, so a replay
//! repeats it exactly. Each cycle probes every pair of the first `MAX_PROBE_FLIGHTS` active
//! flights and every one of them against each special-use volume, and publishes one aircraft-list
//! row per active flight. Work is bounded by the named constants below; a flight that cannot be
//! probed is counted with its reason and listed, never dropped.
//!
//! The separation values are the probe's development values (5 NM, 1,000 ft). They are not
//! facility minima or an operational claim.

use crate::conflict_probe::{
    probe_active_pair, probe_sua, sample_active_trajectory, ConflictProbeScratch, SuaRefusal,
    SuaStatus,
};
use crate::route;
use crate::runtime::FlightEvidence;
use crate::surveillance::ObservedTrack;
use oa_airspace::core::conflict_probe::SUA_HORIZON_MS;
use oa_airspace::core::geom::Area;
use oa_ca::probe::{ProbeStatus, PROBE_HORIZONTAL_M, PROBE_VERTICAL_FT};
use oa_flight::trajectory as t;

/// A probe cycle runs on every frame whose sequence is a multiple of this. Frames come at the
/// one-second cadence and the track feed reports about every 4.8 s, so five frames is one cycle
/// per sensor scan: a faster cycle would re-probe unchanged tracks.
pub const PROBE_CYCLE_FRAMES: u64 = 5;
/// Most active flights probed in one cycle; the rest are counted as over capacity. Pair work is
/// at most 16 × 15 / 2 = 120 pair probes per cycle.
pub const MAX_PROBE_FLIGHTS: usize = 16;
/// Most special-use volumes the session holds; one flight is tested against each per cycle.
pub const MAX_PROBE_SUA_VOLUMES: usize = 8;
/// Development separation values, the probe's own; not facility minima.
pub const PROBE_DEVELOPMENT_HORIZONTAL_M: f64 = PROBE_HORIZONTAL_M;
pub const PROBE_DEVELOPMENT_VERTICAL_FT: f64 = PROBE_VERTICAL_FT;

/// When a special-use volume is active. The schedule itself comes from outside the session; an
/// unknown schedule is refused by the query and counted, never read as active or inactive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuaSchedule {
    Unknown,
    Inactive,
    /// Active for the whole probe horizon.
    Continuous,
    /// Active between two absolute Unix milliseconds.
    Window {
        start_ms: i64,
        end_ms: i64,
    },
}

/// One special-use volume with its altitude band (MSL feet) and schedule. A7.2: cold shell value.
#[derive(Clone, Debug)]
pub struct SuaVolume {
    pub designation: String,
    pub area: Area,
    pub floor_msl_ft: i32,
    pub ceiling_msl_ft: i32,
    pub schedule: SuaSchedule,
}

/// Why an active flight was not probed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotProbed {
    /// No route could be resolved for the flight's plan.
    RouteNotResolved,
    /// The route resolved but the predictor produced no trajectory (for example no active leg).
    NoTrajectory,
    /// More than `MAX_PROBE_FLIGHTS` active flights this cycle.
    OverCapacity,
}

/// What an alert is against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeTarget {
    Aircraft(t::FlightKey),
    Airspace { index: u16, designation: String },
}

/// One predicted loss of separation or airspace entry within the 20-minute horizon.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeAlert {
    pub target: ProbeTarget,
    /// Milliseconds from the track state to the first loss of separation or the airspace entry.
    pub time_to_loss_ms: i64,
    /// Horizontal and vertical separation at the closest approach. Airspace entry has no such
    /// measure (the volume query returns the entry time only), so these are `None` there.
    pub min_horizontal_m: Option<f64>,
    pub min_vertical_ft: Option<f64>,
}

/// One aircraft-list row.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeAircraft {
    pub key: t::FlightKey,
    pub not_probed: Option<NotProbed>,
    /// Soonest first; equal times keep pair order, then volume order.
    pub alerts: Vec<ProbeAlert>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotProbedCounts {
    pub route_not_resolved: u32,
    pub no_trajectory: u32,
    pub over_capacity: u32,
}

/// Flight-to-volume queries the airspace query refused, by its refusal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SuaRefusalCounts {
    pub unknown_schedule: u32,
    pub invalid_window: u32,
    pub unknown_altitude: u32,
    pub geometry_too_large: u32,
    pub invalid_position: u32,
    pub unsampled_possible_entry: u32,
}

/// The published result of one probe cycle. A7.2: cold shell evidence, bounded by the constants.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeCycle {
    pub frame_sequence: u64,
    /// Track state time of the cycle, Unix milliseconds.
    pub state_ms: i64,
    pub development_horizontal_m: f64,
    pub development_vertical_ft: f64,
    pub active_flights: u32,
    pub probed_flights: u32,
    pub not_probed: NotProbedCounts,
    pub pairs_probed: u32,
    /// Pairs the probe refused (for example a time-axis or position it cannot compare).
    pub pairs_refused: u32,
    pub sua_volumes: u32,
    /// Volumes skipped this cycle because their schedule says inactive.
    pub sua_inactive: u32,
    pub sua_refused: SuaRefusalCounts,
    pub aircraft: Vec<ProbeAircraft>,
}

/// One in-capacity active flight: its key and either the predictor input or why none exists.
pub(crate) struct CycleFlight<'a> {
    pub key: t::FlightKey,
    pub input: Option<t::TrajectoryIssueInput<'a>>,
}

fn bump(count: &mut u32) {
    *count = count.saturating_add(1);
}

fn count_of(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn note_refusal(counts: &mut SuaRefusalCounts, refusal: SuaRefusal) {
    match refusal {
        SuaRefusal::None => {}
        SuaRefusal::UnknownSchedule => bump(&mut counts.unknown_schedule),
        SuaRefusal::InvalidWindow => bump(&mut counts.invalid_window),
        SuaRefusal::UnknownAltitude => bump(&mut counts.unknown_altitude),
        SuaRefusal::GeometryTooLarge => bump(&mut counts.geometry_too_large),
        SuaRefusal::InvalidPosition => bump(&mut counts.invalid_position),
        SuaRefusal::UnsampledPossibleEntry => bump(&mut counts.unsampled_possible_entry),
    }
}

fn push_alert(rows: &mut [ProbeAircraft], index: usize, alert: ProbeAlert) {
    if let Some(row) = rows.get_mut(index) {
        row.alerts.push(alert);
    }
}

/// Probe each flight against every volume and every other flight. `flights` holds at most
/// `MAX_PROBE_FLIGHTS` entries (the caller splits the rest into `over_capacity`), which bounds
/// the pair work.
pub(crate) fn probe_cycle(
    frame_sequence: u64,
    state_ms: i64,
    flights: &[CycleFlight<'_>],
    over_capacity: &[t::FlightKey],
    volumes: &[SuaVolume],
    scratch: &mut ConflictProbeScratch,
) -> ProbeCycle {
    let sua_inactive = volumes
        .iter()
        .filter(|volume| volume.schedule == SuaSchedule::Inactive)
        .count();
    let mut cycle = ProbeCycle {
        frame_sequence,
        state_ms,
        development_horizontal_m: PROBE_DEVELOPMENT_HORIZONTAL_M,
        development_vertical_ft: PROBE_DEVELOPMENT_VERTICAL_FT,
        active_flights: count_of(flights.len().saturating_add(over_capacity.len())),
        probed_flights: 0,
        not_probed: NotProbedCounts::default(),
        pairs_probed: 0,
        pairs_refused: 0,
        sua_volumes: count_of(volumes.len()),
        sua_inactive: count_of(sua_inactive),
        sua_refused: SuaRefusalCounts::default(),
        aircraft: Vec::with_capacity(flights.len().saturating_add(over_capacity.len())),
    };
    let mut probeable: Vec<(usize, &t::TrajectoryIssueInput<'_>)> =
        Vec::with_capacity(flights.len());
    for (index, flight) in flights.iter().enumerate() {
        let mut row = ProbeAircraft {
            key: flight.key,
            not_probed: None,
            alerts: Vec::new(),
        };
        match flight.input.as_ref() {
            None => {
                row.not_probed = Some(NotProbed::RouteNotResolved);
                bump(&mut cycle.not_probed.route_not_resolved);
            }
            Some(input) => match sample_active_trajectory(input, scratch) {
                None => {
                    row.not_probed = Some(NotProbed::NoTrajectory);
                    bump(&mut cycle.not_probed.no_trajectory);
                }
                Some(trajectory) => {
                    for (volume_index, volume) in volumes.iter().enumerate() {
                        let (known, start_ms, end_ms) = match volume.schedule {
                            SuaSchedule::Inactive => continue,
                            SuaSchedule::Unknown => (false, 0, 0),
                            SuaSchedule::Continuous => (
                                true,
                                input.track.state_ms,
                                input.track.state_ms.saturating_add(SUA_HORIZON_MS),
                            ),
                            SuaSchedule::Window { start_ms, end_ms } => (true, start_ms, end_ms),
                        };
                        let result = probe_sua(
                            trajectory,
                            &volume.area,
                            known,
                            start_ms,
                            end_ms,
                            volume.floor_msl_ft,
                            volume.ceiling_msl_ft,
                        );
                        match result.status {
                            SuaStatus::Clear => {}
                            SuaStatus::Unavailable => {
                                note_refusal(&mut cycle.sua_refused, result.refusal);
                            }
                            SuaStatus::Entry => row.alerts.push(ProbeAlert {
                                target: ProbeTarget::Airspace {
                                    index: u16::try_from(volume_index).unwrap_or(u16::MAX),
                                    designation: volume.designation.clone(),
                                },
                                time_to_loss_ms: result
                                    .entry_ms
                                    .saturating_sub(input.track.state_ms),
                                min_horizontal_m: None,
                                min_vertical_ft: None,
                            }),
                        }
                    }
                    probeable.push((index, input));
                }
            },
        }
        cycle.aircraft.push(row);
    }
    cycle.probed_flights = count_of(probeable.len());
    for (slot, &(first, a)) in probeable.iter().enumerate() {
        for &(second, b) in probeable.iter().skip(slot + 1) {
            let result = probe_active_pair(a, b, scratch);
            match result.status {
                ProbeStatus::Unavailable => bump(&mut cycle.pairs_refused),
                ProbeStatus::Clear => bump(&mut cycle.pairs_probed),
                ProbeStatus::Loss => {
                    bump(&mut cycle.pairs_probed);
                    let time_to_loss_ms = result.first_loss_ms.saturating_sub(a.track.state_ms);
                    for (row, other) in [(first, b.key), (second, a.key)] {
                        push_alert(
                            &mut cycle.aircraft,
                            row,
                            ProbeAlert {
                                target: ProbeTarget::Aircraft(other),
                                time_to_loss_ms,
                                min_horizontal_m: Some(result.cpa_horizontal_m),
                                min_vertical_ft: Some(result.cpa_vertical_ft),
                            },
                        );
                    }
                }
            }
        }
    }
    for row in &mut cycle.aircraft {
        row.alerts.sort_by_key(|alert| alert.time_to_loss_ms);
    }
    for key in over_capacity {
        bump(&mut cycle.not_probed.over_capacity);
        cycle.aircraft.push(ProbeAircraft {
            key: *key,
            not_probed: Some(NotProbed::OverCapacity),
            alerts: Vec::new(),
        });
    }
    cycle
}

/// Run the cycle for one published frame, or return `None` off-cycle. `flights` and `observed`
/// are the frame's rows, aligned by index. An active flight is a track with a matched flight view;
/// the runtime matches one only for an active or departed plan.
pub(crate) fn run_frame_cycle(
    store: &route::RouteStore,
    flights: &[FlightEvidence],
    observed: &[ObservedTrack],
    cutoff_ns: i64,
    frame_sequence: u64,
    volumes: &[SuaVolume],
) -> Result<Option<ProbeCycle>, String> {
    if frame_sequence % PROBE_CYCLE_FRAMES != 0 {
        return Ok(None);
    }
    let state_ms = route::receipt_cutoff_ms(cutoff_ns)?;
    let mut prepared: Vec<(t::FlightKey, Option<route::PreparedRouteIssue>)> =
        Vec::with_capacity(MAX_PROBE_FLIGHTS);
    let mut over_capacity = Vec::new();
    for (row, track) in flights.iter().zip(observed) {
        let Some(view) = row.view.as_ref() else {
            continue;
        };
        let key = route::flight_key(view);
        if prepared.len() < MAX_PROBE_FLIGHTS {
            prepared.push((
                key,
                route::prepare_route_issue(store, view, track, cutoff_ns, frame_sequence).ok(),
            ));
        } else {
            over_capacity.push(key);
        }
    }
    let cycle_flights: Vec<CycleFlight<'_>> = prepared
        .iter()
        .map(|(key, issue)| CycleFlight {
            key: *key,
            input: issue.as_ref().map(route::prepared_input),
        })
        .collect();
    let mut scratch = Box::new(ConflictProbeScratch::new());
    Ok(Some(probe_cycle(
        frame_sequence,
        state_ms,
        &cycle_flights,
        &over_capacity,
        volumes,
        &mut scratch,
    )))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use oa_flight::trajectory::*;

    fn fix() -> FixIdentity {
        FixIdentity {
            ident: RouteIdentifier {
                len: 3,
                bytes: *b"FIX\0\0\0\0\0\0\0\0\0",
            },
            region: *b"US\0\0",
            scope: RouteIdentifier {
                len: 3,
                bytes: *b"ZAU\0\0\0\0\0\0\0\0\0",
            },
            class: 1,
        }
    }

    fn point(lon_e7: i32) -> RoutePoint {
        RoutePoint {
            lat_e7: 0,
            lon_e7,
            min_altitude_ft: NO_ALTITUDE_FT,
            max_altitude_ft: NO_ALTITUDE_FT,
            min_speed_mmps: NO_SPEED_MMPS,
            max_speed_mmps: NO_SPEED_MMPS,
            fix: fix(),
            altitude_constraint_kind: AltitudeConstraintKind::None,
            speed_constraint_kind: SpeedConstraintKind::None,
            geometry: PathGeometry::GreatCircleLeg,
            speed_reference: SpeedReference::GroundSpeed,
            reserved: [0; 1],
        }
    }

    /// A flight at latitude 0 on `lon_e7`, due east at 100 m/s to a point far down the equator,
    /// whose track state is at `state_ms`.
    fn flight<'a>(
        number: u8,
        lon_e7: i32,
        state_ms: i64,
        points: &'a [RoutePoint],
    ) -> TrajectoryIssueInput<'a> {
        let address = u32::from(number);
        let mut plan = *b"PLAN\0\0\0\0\0\0\0\0";
        plan[4] = b'0' + number;
        let key = FlightKey {
            gufi: [number; 16],
            aircraft_address: address,
            centre: *b"KZNY",
            plan_id: plan,
        };
        let fix = fix();
        TrajectoryIssueInput {
            key,
            route: RouteProvenance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 1,
                payload_sha256: [7; 32],
                key,
                reserved: [0; 4],
            },
            cutoff_ms: 1_000_000,
            max_track_age_ms: 5_000,
            owner: OwnerProvenance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 4,
                owner_unit: *b"ZAU1\0\0\0\0",
                owner_state: OwnerState::Known,
                reserved: [0; 7],
            },
            route_cursor: Some(ActiveRouteCursor {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 2,
                route_payload_sha256: [7; 32],
                key,
                next_fix: fix,
                reserved: [0; 5],
            }),
            track: CurrentTrack {
                state_ms,
                newest_source_ms: 999_000,
                available_ms: 1_000_000,
                message_id: 3,
                aircraft_address: address,
                lat_e7: 0,
                lon_e7,
                altitude_ft: 10_000,
                vertical_rate_fpm: 0,
                groundspeed_mmps: 100_000,
            },
            clearance: Clearance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 5,
                min_altitude_ft: 0,
                max_altitude_ft: 40_000,
                altitude_at_fix_ft: NO_ALTITUDE_FT,
                form: ClearanceForm::Window,
                reserved: [0; 3],
            },
            eta_target: EtaTarget {
                present: false,
                fix,
            },
            points,
        }
    }

    fn entry<'a>(input: &TrajectoryIssueInput<'a>) -> CycleFlight<'a> {
        CycleFlight {
            key: input.key,
            input: Some(TrajectoryIssueInput {
                points: input.points,
                ..*input
            }),
        }
    }

    // REQ: OA-REG-060
    #[test]
    fn every_sua_refusal_has_its_own_count() {
        let mut counts = SuaRefusalCounts::default();
        for refusal in [
            SuaRefusal::None,
            SuaRefusal::UnknownSchedule,
            SuaRefusal::InvalidWindow,
            SuaRefusal::InvalidWindow,
            SuaRefusal::UnknownAltitude,
            SuaRefusal::GeometryTooLarge,
            SuaRefusal::InvalidPosition,
            SuaRefusal::UnsampledPossibleEntry,
        ] {
            note_refusal(&mut counts, refusal);
        }
        assert_eq!(
            counts,
            SuaRefusalCounts {
                unknown_schedule: 1,
                invalid_window: 2,
                unknown_altitude: 1,
                geometry_too_large: 1,
                invalid_position: 1,
                unsampled_possible_entry: 1,
            }
        );
    }

    // Tracks from different state epochs are not compared as if they were simultaneous: the
    // pair is counted refused, and each flight is still probed on its own.
    // REQ: OA-ENC-023, OA-REG-060
    #[test]
    fn a_pair_from_different_track_epochs_is_refused_and_counted() {
        let points = [point(200_000_000)];
        let a = flight(1, 0, 999_000, &points);
        let b = flight(2, 2_000_000, 1_000_000, &points);
        let cycle = probe_cycle(
            15,
            1_000_000,
            &[entry(&a), entry(&b)],
            &[],
            &[],
            &mut ConflictProbeScratch::new(),
        );
        assert_eq!((cycle.probed_flights, cycle.active_flights), (2, 2));
        assert_eq!((cycle.pairs_probed, cycle.pairs_refused), (0, 1));
        assert!(cycle.aircraft.iter().all(|row| row.alerts.is_empty()));
    }

    // Both of a closing pair's rows carry the other flight, and a third flight that never
    // closes on either is not named.
    // REQ: OA-ENC-023, OA-REG-060
    #[test]
    fn a_closing_pair_names_each_other_and_a_third_is_not_named() {
        let (east, west, away) = (
            [point(200_000_000)],
            [point(-200_000_000)],
            [point(202_000_000)],
        );
        let a = flight(1, 0, 1_000_000, &east);
        let b = flight(2, 2_000_000, 1_000_000, &west);
        let c = flight(3, 2_000_000, 1_000_000, &away);
        // Flight c starts where b does but flies east at a's speed, so it never closes on a.
        let cycle = probe_cycle(
            5,
            1_000_000,
            &[entry(&a), entry(&b), entry(&c)],
            &[],
            &[],
            &mut ConflictProbeScratch::new(),
        );
        assert_eq!(cycle.pairs_probed + cycle.pairs_refused, 3);
        let named = |index: usize| -> Vec<u32> {
            cycle.aircraft[index]
                .alerts
                .iter()
                .map(|alert| match &alert.target {
                    ProbeTarget::Aircraft(key) => key.aircraft_address,
                    ProbeTarget::Airspace { .. } => 0,
                })
                .collect()
        };
        assert!(named(0).contains(&2) && !named(0).contains(&3));
        assert!(named(1).contains(&1));
    }

    // REQ: OA-REG-060
    #[test]
    fn over_capacity_keys_are_listed_after_the_probed_flights() {
        let points = [point(200_000_000)];
        let a = flight(1, 0, 1_000_000, &points);
        let extra = [
            flight(2, 0, 1_000_000, &points).key,
            flight(3, 0, 1_000_000, &points).key,
        ];
        let cycle = probe_cycle(
            5,
            1_000_000,
            &[entry(&a)],
            &extra,
            &[],
            &mut ConflictProbeScratch::new(),
        );
        assert_eq!(cycle.active_flights, 3);
        assert_eq!(cycle.probed_flights, 1);
        assert_eq!(cycle.not_probed.over_capacity, 2);
        assert_eq!(cycle.aircraft.len(), 3);
        assert_eq!(cycle.aircraft[0].not_probed, None);
        assert_eq!(cycle.aircraft[1].key, extra[0]);
        assert_eq!(cycle.aircraft[2].key, extra[1]);
        assert!(cycle.aircraft[1..]
            .iter()
            .all(|row| row.not_probed == Some(NotProbed::OverCapacity)));
    }
}
