//! The cycle by a preset's upper volume (2,000 ft from 41,300 ft): the prefilters leave out no
//! pair the probe finds in loss by it, and flights away from it are judged as without it.

use super::*;
use crate::conflict_probe::{probe_sampled_pair_counting_skips, sample_active_trajectory_into};
use oa_ca::{ca_preset_parse, CaConfig};

const WORLD: &str = "box,-900000000,900000000,-1800000000,1800000000";
const FLOOR_FT: i64 = 41_300;

/// Conflict alert's configuration on a preset of these volumes and 1,000 ft everywhere else.
fn preset(volumes: &[String]) -> CaConfig {
    let lines: String = volumes.iter().map(|v| format!("volume={v}\n")).collect();
    let text = format!(
        "OACA-PRESET-1\nfacility=ZAU\ndefault={WORLD},-2000,60000,9260,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n{lines}"
    );
    crate::surveillance::regional_ca_config(
        crate::surveillance::DEFAULT_SURVEILLANCE_PROFILE,
        Some(&ca_preset_parse(text.as_bytes(), "ZAU").unwrap()),
    )
}

fn upper() -> CaConfig {
    preset(&[format!("{WORLD},{FLOOR_FT},60000,9260,2000")])
}

/// `flight_of` with a clearance that lets the flight climb past the volume's floor.
fn cleared<'a>(spec: &Spec, points: &'a [RoutePoint]) -> TrajectoryIssueInput<'a> {
    let mut input = flight_of(spec, points);
    input.clearance.max_altitude_ft = 60_000;
    input
}

/// The route of `flight`, and for half of the draws a turn on it 10 to 1,100 s ahead.
fn turning(rng: &mut Lcg, (spec, [end]): &(Spec, [RoutePoint; 1])) -> Vec<RoutePoint> {
    if rng.between(0, 1) == 0 {
        return vec![*end];
    }
    // The route's end is 20 degrees of latitude away, 2,224 km.
    let ahead_m = f64::from(spec.speed_mmps) / 1_000.0 * rng.between(10, 1_100) as f64;
    let part =
        |from: i32, to: i32| from + (f64::from(to - from) * ahead_m / 2_224_000.0).round() as i32;
    let turn = point_at(part(spec.lat_e7, end.lat_e7), part(spec.lon_e7, end.lon_e7));
    let mut beside = |at: i32, most: i32| {
        let moved = i64::from(at) + rng.between(-100_000_000, 100_000_000);
        i32::try_from(moved.clamp(i64::from(-most), i64::from(most))).unwrap()
    };
    let mut after = point_at(
        beside(turn.lat_e7, 850_000_000),
        beside(turn.lon_e7, 1_790_000_000),
    );
    // Another fix than the one the flight goes to first.
    after.fix.class = 2;
    vec![turn, after]
}

/// A volume of 1,000 ft up to 43,000 ft about the start of a flight, up to 1.8 degrees each way.
fn shield(rng: &mut Lcg, spec: &Spec) -> String {
    let mut side = |at: i32, sign: i64, most: i64| {
        (i64::from(at) + sign * rng.between(100_000, 18_000_000)).clamp(-most, most)
    };
    let (south, north) = (
        side(spec.lat_e7, -1, 900_000_000),
        side(spec.lat_e7, 1, 900_000_000),
    );
    let (west, east) = (
        side(spec.lon_e7, -1, 1_800_000_000),
        side(spec.lon_e7, 1, 1_800_000_000),
    );
    format!("box,{south},{north},{west},{east},-2000,43000,9260,1000")
}

fn cycle_by(flights: &[CycleFlight<'_>], minima: &ProbeMinima<'_>) -> ProbeCycle {
    let budget = 64 * MIN_PAIR_SAMPLES;
    probe_cycle(
        5,
        1_000_000,
        flights,
        budget,
        (NO_VOLUMES, SuaNotLoaded::default(), minima),
        &mut ProbeWorkspace::new(16, budget),
    )
}

// The pairs of the prefilter property, moved to altitudes about the volume's floor, a third of
// them with a radius of up to 2 km. Whatever the whole-horizon boxes or the segment boxes leave
// out, the probe finds clear by the volume's minimum; and a loss at 1,000 ft everywhere is still
// one. A quarter of the pairs have the larger minimum in a layer of 100 ft and in an area beside
// the flights, where only the midpoint may be in it, and a quarter have a volume of 1,000 ft about
// them that comes before the upper one and hides a part of it. Half of the flights turn once, at a
// time of their own, so that the pair's segments are parts of 30 s.
// REQ: OA-REG-073, OA-REG-074
#[test]
fn the_prefilters_leave_out_no_pair_in_loss_by_the_upper_volumes_minimum() {
    let mut rng = Lcg(0x5e6_0003);
    let mut scratch = ConflictProbeScratch::new();
    let mut table = [EMPTY_PROBE_TRAJECTORY; 2];
    let mut legs = [EMPTY_ROUTE_LEGS; 2];
    let mut segments = [EMPTY_SEGMENTS; 2];
    let (mut left_out, mut only_by_volume, mut losses) = (0u32, 0u32, 0u32);
    let (mut turned, mut hidden) = (0u32, 0u32);
    let global = upper();
    for round in 0..60_000u32 {
        let mut pair = property_pair(&mut rng, round);
        // The altitude of the first is drawn anew and the second keeps its distance, stretched to
        // three times on some, so that many are 1,000 to 3,000 ft apart.
        let base = i32::try_from(FLOOR_FT + rng.between(-2_500, 2_500)).unwrap();
        let apart = (pair[1].0.altitude_ft - pair[0].0.altitude_ft)
            * i32::try_from(rng.between(1, 3)).unwrap();
        let sign = if rng.between(0, 1) == 0 { 1 } else { -1 };
        pair[0].0.altitude_ft = base;
        pair[1].0.altitude_ft = base + sign * apart;
        let routes = [0, 1].map(|side| turning(&mut rng, &pair[side]));
        let local;
        let config = if round % 4 == 2 {
            local = preset(&[
                shield(&mut rng, &pair[0].0),
                format!("{WORLD},{FLOOR_FT},60000,9260,2000"),
            ]);
            &local
        } else if round % 4 == 3 {
            let (lat, lon) = (i64::from(pair[0].0.lat_e7), i64::from(pair[0].0.lon_e7));
            let (north, east) = (
                rng.between(-1_800_000, 1_800_000),
                rng.between(-1_800_000, 1_800_000),
            );
            let layer_ft = FLOOR_FT - rng.between(0, 2_000);
            local = preset(&[
                format!("{WORLD},{layer_ft},{},9260,2000", layer_ft + 100),
                format!(
                    "box,{},{},{},{},0,60000,9260,3000",
                    lat + north,
                    (lat + north + 200_000).min(900_000_000),
                    lon + east,
                    (lon + east + 200_000).min(1_800_000_000)
                ),
            ]);
            &local
        } else {
            &global
        };
        let minima = ProbeMinima::of(config);
        let inputs = [
            cleared(&pair[0].0, &routes[0]),
            cleared(&pair[1].0, &routes[1]),
        ];
        let radii = [0, 1].map(|_| {
            let most = if round % 3 == 0 { 2_000_000 } else { 1 };
            u32::try_from(rng.between(1, most)).unwrap()
        });
        let sampled = [0, 1].into_iter().all(|side| {
            let ok = sample_active_trajectory_into(
                &inputs[side],
                &mut scratch,
                &mut table[side],
                &mut legs[side],
            );
            table[side].r95_mm = radii[side];
            ok
        });
        if !sampled {
            continue;
        }
        let widest_radius_m = r95_whole_m(radii[0].max(radii[1]));
        let mut boxes = [0, 1].map(|side| FlightBox::of(&table[side]));
        for side in [0, 1] {
            assert!(segments_of(&table[side], &mut segments[side]));
        }
        let aside = aside_of(widest_radius_m, &boxes, &segments);
        for side in [0, 1] {
            widen_for_minima(&minima, &aside, &mut boxes[side], &mut segments[side]);
        }
        let out = !boxes_may_conflict(&boxes[0], &boxes[1])
            || provably_clear(&segments[0], &boxes[0], &segments[1], &boxes[1]);
        let mut judged = |minima: &ProbeMinima<'_>| {
            let side = |side: usize| SampledFlight {
                input: &inputs[side],
                trajectory: &table[side],
                legs: &legs[side],
            };
            probe_sampled_pair_counting_skips(side(0), side(1), minima, &mut scratch).0
        };
        let by_volume = judged(&minima);
        let uniform = judged(UNIFORM);
        assert_ne!(by_volume.status, ProbeStatus::Unavailable, "round {round}");
        left_out += u32::from(out);
        turned += u32::from(table.iter().any(|t| t.sample_count > 41));
        if by_volume.status == ProbeStatus::Loss {
            losses += 1;
            assert!(!out, "round {round}: a pair in loss was left out");
            only_by_volume += u32::from(uniform.status == ProbeStatus::Clear);
        } else {
            hidden += u32::from(
                round % 4 == 2 && judged(&ProbeMinima::of(&global)).status == ProbeStatus::Loss,
            );
            assert_eq!(uniform.status, ProbeStatus::Clear, "round {round}: lost");
        }
    }
    assert!(losses >= 5_000, "{losses}");
    assert!(only_by_volume >= 1_000, "{only_by_volume}");
    assert!(left_out >= 10_000, "{left_out}");
    assert!(turned >= 10_000, "{turned}");
    assert!(hidden >= 100, "{hidden}");
}

// Through the whole cycle: two flights 1,500 ft apart on one track are in loss with either in the
// upper volume, one at 41,300 ft and one 1,999 ft below it too; exactly 2,000 ft apart they are
// not. A flight whose climb rate is unknown has no prediction: it is listed as not probed, never
// as clear.
// REQ: OA-REG-073
#[test]
fn a_cycle_judges_and_admits_a_pair_by_the_upper_volume() {
    let config = upper();
    let minima = ProbeMinima::of(&config);
    let points = [point(200_000_000)];
    let at = |number: u32, altitude_ft: i32, vertical_rate_fpm: i32| {
        let spec = Spec {
            altitude_ft,
            vertical_rate_fpm,
            ..spec(number, 0, 1_000_000)
        };
        cleared(&spec, &points)
    };
    for (low_ft, high_ft, by_volume, uniform) in [
        (42_000, 43_500, true, false),
        (40_000, 41_500, true, false),
        (39_301, 41_300, true, false),
        (39_300, 41_300, false, false),
        (39_700, 41_200, false, false),
        (42_000, 42_900, true, true),
    ] {
        let (a, b) = (at(1, low_ft, 0), at(2, high_ft, 0));
        for (minima, expected) in [(&minima, by_volume), (UNIFORM, uniform)] {
            let cycle = cycle_by(&[entry(&a), entry(&b)], minima);
            let found = cycle.aircraft.iter().filter(|r| !r.alerts.is_empty());
            let expected = if expected { 2 } else { 0 };
            assert_eq!(found.count(), expected, "{low_ft} and {high_ft} ft");
            assert_eq!(cycle.state, ProbeState::Complete);
        }
    }
    let (a, b) = (at(1, 42_000, 0), at(2, 43_500, NO_VERTICAL_RATE_FPM));
    let cycle = cycle_by(&[entry(&a), entry(&b)], &minima);
    assert_eq!(cycle.aircraft[1].not_probed, Some(NotProbed::NoTrajectory));
    assert_eq!((cycle.pairs_probed, cycle.not_probed.no_trajectory), (0, 1));
}

// Only the midpoint is in a layer of 2,000 ft, and the prefilters admit the pair, 1,800 ft apart at
// its loss. First both are level. Then the midpoint is in the layer only as the segment begins,
// 3,300 ft apart, and the loss is at its end, when the lower flight has climbed 1,500 ft.
// REQ: OA-REG-073, OA-REG-074
#[test]
fn a_pair_with_only_its_midpoint_in_a_volume_is_admitted() {
    let points = [point(200_000_000)];
    let at = |number: u32, altitude_ft: i32, vertical_rate_fpm: i32, max_ft: i32| {
        let spec = Spec {
            altitude_ft,
            vertical_rate_fpm,
            ..spec(number, 0, 1_000_000)
        };
        let mut input = cleared(&spec, &points);
        input.clearance.max_altitude_ft = max_ft;
        input
    };
    let high = at(2, 42_000, 0, 60_000);
    for (layer, low) in [
        ("41050,41150", at(1, 40_200, 0, 60_000)),
        ("40300,40400", at(1, 38_700, 3_000, 40_200)),
    ] {
        let config = preset(&[format!("{WORLD},{layer},9260,2000")]);
        let cycle = cycle_by(&[entry(&low), entry(&high)], &ProbeMinima::of(&config));
        let screened = (cycle.pairs_probed, cycle.pairs_prefiltered);
        assert_eq!(screened, (1, 0), "{layer}");
        assert!(
            cycle.aircraft.iter().all(|row| row.alerts.len() == 1),
            "{layer}"
        );
    }
}

// The lower flight is in an area of 2,000 ft only as the segment begins, 16.2 km from the higher
// one, which flies across its track; the loss is at the end, 9 km apart, by when it has flown
// 7.5 km. The higher flight's box allows for that.
// REQ: OA-REG-073, OA-REG-074
#[test]
fn an_area_the_lower_flight_leaves_before_the_loss_admits_the_pair() {
    let east = |metres: f64| (metres / 111_190.0 * 1e7) as i64;
    let (from, to) = (east(16_000.0), east(16_400.0));
    let config = preset(&[format!(
        "box,-1000000,1000000,{from},{to},0,60000,9260,2000"
    )]);
    let high = heading_flight(1, 0, 0, 0.0, 50, 42_000, 0);
    let low = heading_flight(2, 0, east(16_200.0), 270.0, 250, 40_200, 0);
    let (high, low) = (cleared(&high.0, &high.1), cleared(&low.0, &low.1));
    let cycle = cycle_by(&[entry(&high), entry(&low)], &ProbeMinima::of(&config));
    assert_eq!((cycle.pairs_probed, cycle.pairs_prefiltered), (1, 0));
    assert!(cycle.aircraft.iter().all(|row| row.alerts.len() == 1));
}

// A cycle of flights that stay under the upper volume is the same in every field with the volume
// and without: the same pairs are left out, probed and in loss, for the same work.
// REQ: OA-REG-073
#[test]
fn a_cycle_with_no_flight_in_the_upper_volume_is_what_it_was() {
    let config = upper();
    let mut rng = Lcg(0x5e6_0004);
    let mut in_loss = 0;
    for _ in 0..200 {
        let pairs: Vec<_> = (0..6).map(|i| property_pair(&mut rng, 7 * i + 3)).collect();
        let mut specs: Vec<(Spec, [RoutePoint; 1])> = pairs.into_iter().flatten().collect();
        for (index, (spec, _)) in specs.iter_mut().enumerate() {
            spec.number = u32::try_from(index).unwrap() + 1;
            spec.altitude_ft += 5_000;
            // One place, so that the pairs mix.
            spec.lat_e7 = i32::try_from(rng.between(0, 500_000)).unwrap();
            spec.lon_e7 = i32::try_from(rng.between(0, 500_000)).unwrap();
        }
        assert!(specs
            .iter()
            .all(|(s, _)| i64::from(s.altitude_ft) < FLOOR_FT + 700));
        specs.retain(|(s, _)| i64::from(s.altitude_ft) < FLOOR_FT);
        let inputs: Vec<_> = specs.iter().map(|(s, p)| flight_of(s, p)).collect();
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let with = cycle_by(&flights, &ProbeMinima::of(&config));
        assert_eq!(with, cycle_by(&flights, UNIFORM));
        in_loss += with
            .aircraft
            .iter()
            .filter(|r| !r.alerts.is_empty())
            .count();
    }
    assert!(in_loss > 100, "{in_loss}");
}
