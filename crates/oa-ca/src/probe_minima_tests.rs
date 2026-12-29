//! The probe's vertical minimum against conflict alert's own lookup, and the probe by it. Every
//! volume below is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_safety::geom::polygon_new;

use crate::cycle_equiv::config;
use crate::probe::{
    probe_pair_counting_skips, probe_pair_unskipped, ProbeStatus, ProbeTrajectory,
    NO_PROBE_TIME_MS, PROBE_HORIZONTAL_M, PROBE_MAX_GAP_MS, PROBE_MAX_SAMPLES, PROBE_VERTICAL_FT,
};
use crate::probe_minima::{ProbeMinima, Stretch};
use crate::types::{Area, CaConfig, Volume, FIVE_NM_M};
use crate::volume::{pair_minima_over, volume_minima};

const WORLD: Area = Area::Box {
    lat_min_e7: -900_000_000,
    lat_max_e7: 900_000_000,
    lon_min_e7: -1_800_000_000,
    lon_max_e7: 1_800_000_000,
};

fn volume(area: Area, band: (i32, i32), v_ft: f64) -> Volume {
    Volume {
        area,
        alt_lo_ft: band.0,
        alt_hi_ft: band.1,
        h_m: FIVE_NM_M,
        v_ft,
    }
}

fn square(lat: (i32, i32), lon: (i32, i32)) -> Area {
    Area::Box {
        lat_min_e7: lat.0,
        lat_max_e7: lat.1,
        lon_min_e7: lon.0,
        lon_max_e7: lon.1,
    }
}

fn settings(default_ft: f64, volumes: &[Volume]) -> CaConfig {
    let mut out = config();
    out.default_volume = volume(WORLD, (-2_000, 60_000), default_ft);
    out.volumes[..volumes.len()].copy_from_slice(volumes);
    out.n_volumes = volumes.len();
    out
}

struct Lcg(u64);

impl Lcg {
    fn between(&mut self, low: i64, high: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        low + ((self.0 >> 33) % (high - low + 1) as u64) as i64
    }

    fn int(&mut self, low: i64, high: i64) -> i32 {
        self.between(low, high) as i32
    }

    /// Two to five volumes about latitude 40, longitude -90 and 41,000 ft, boxes and triangles, and
    /// a default that is sometimes the larger.
    fn settings(&mut self) -> CaConfig {
        const MINIMA: [f64; 5] = [300.0, 1_000.0, 1_500.0, 2_000.0, 3_000.0];
        let mut volumes = [volume(WORLD, (0, 0), 0.0); 5];
        let count = self.between(2, 5) as usize;
        for slot in &mut volumes[..count] {
            let (lat, lon) = (
                self.int(395_000_000, 405_000_000),
                self.int(-905_000_000, -895_000_000),
            );
            let size = self.int(100_000, 8_000_000);
            let area = match self.between(0, 3) {
                0 => WORLD,
                1 => square((lat - size, lat + size), (lon - size, lon + size)),
                _ => {
                    let (north, east) = (
                        self.int(100_000, 8_000_000),
                        self.int((-size).into(), size.into()),
                    );
                    let corners = [(lat, lon), (lat, lon + size), (lat + north, lon + east)];
                    Area::Polygon(polygon_new(&corners).unwrap())
                }
            };
            let low = self.int(36_000, 43_000);
            let high = low + self.int(100, 20_000);
            *slot = volume(area, (low, high), MINIMA[self.between(0, 4) as usize]);
        }
        let default_ft = MINIMA[self.between(0, 4) as usize];
        settings(default_ft, &volumes[..count])
    }
}

// The minimum of a stretch is no smaller than conflict alert's at any place in it, nor than that
// of a stretch inside it; it is the value of one of the volumes; and it is above 1,000 ft for the
// drawn stretches about as often as below, so the comparison sees both.
// REQ: OA-REG-073
#[test]
fn a_stretch_is_given_no_less_than_conflict_alert_gives_any_place_in_it() {
    let mut rng = Lcg(0x5e9a_0001);
    let (mut raised, mut plain) = (0u32, 0u32);
    for _ in 0..4_000 {
        let cfg = rng.settings();
        let minima = ProbeMinima::of(&cfg);
        for _ in 0..10 {
            let span = |rng: &mut Lcg, low: i64, high: i64, most: i64| {
                let from = rng.between(low, high);
                (from, from + rng.between(0, most))
            };
            let outer = Stretch {
                lat_e7: span(&mut rng, 390_000_000, 410_000_000, 700_000),
                lon_e7: span(&mut rng, -910_000_000, -890_000_000, 700_000),
                alt_ft: span(&mut rng, 34_000, 46_000, 1_500),
            };
            let given = minima.over(&outer);
            assert!(
                given == PROBE_VERTICAL_FT
                    || given == cfg.default_volume.v_ft
                    || cfg.volumes[..cfg.n_volumes].iter().any(|v| v.v_ft == given)
            );
            if given > PROBE_VERTICAL_FT {
                raised += 1;
            } else {
                plain += 1;
            }
            for _ in 0..8 {
                let mut inside = |(low, high): (i64, i64)| rng.between(low, high);
                let (lat, lon, alt) = (
                    inside(outer.lat_e7),
                    inside(outer.lon_e7),
                    inside(outer.alt_ft),
                );
                let (_, there) = volume_minima(&cfg, lat as i32, lon as i32, Some(alt as f64));
                assert!(given >= there, "{given} under {there} in {outer:?}");
                let inner = Stretch {
                    lat_e7: (lat, outer.lat_e7.1),
                    lon_e7: (outer.lon_e7.0, lon),
                    alt_ft: (alt, alt),
                };
                assert!(minima.over(&inner) <= given, "{inner:?} in {outer:?}");
            }
        }
    }
    assert!(raised > 5_000 && plain > 5_000, "{raised} {plain}");
}

// A stretch that one volume holds whole is given that volume's minimum and none of a later one,
// one that leaves it is given the larger of the two, a box or a polygon to the side gives nothing,
// and no volume gives less than 1,000 ft.
// REQ: OA-REG-073
#[test]
fn a_stretch_is_given_the_minimum_of_the_volumes_it_meets_and_no_other() {
    let near = square((399_000_000, 401_000_000), (-901_000_000, -899_000_000));
    let corners = [
        (399_000_000, -901_000_000),
        (399_000_000, -899_000_000),
        (401_000_000, -899_000_000),
        (401_000_000, -901_000_000),
    ];
    let polygon = Area::Polygon(polygon_new(&corners).unwrap());
    let at = |lat: (i64, i64), alt_ft: (i64, i64)| Stretch {
        lat_e7: lat,
        lon_e7: (-900_100_000, -900_000_000),
        alt_ft,
    };
    let here = (400_000_000, 400_100_000);
    for area in [near, polygon] {
        // 1,000 ft in the area up to 43,000 ft, 2,000 ft above 41,300 ft everywhere else.
        let shield = volume(area, (0, 43_000), 1_000.0);
        let cfg = settings(300.0, &[shield, volume(WORLD, (41_300, 60_000), 2_000.0)]);
        let minima = ProbeMinima::of(&cfg);
        assert_eq!(minima.widest_ft(), 2_000.0);
        for (lat, alt_ft, expected) in [
            (here, (42_000, 42_000), 1_000.0),
            (here, (42_000, 43_000), 1_000.0),
            (here, (42_000, 43_001), 2_000.0),
            ((400_900_000, 401_100_000), (42_000, 42_000), 2_000.0),
            ((402_000_000, 402_100_000), (42_000, 42_000), 2_000.0),
            ((402_000_000, 402_100_000), (41_299, 41_299), 1_000.0),
            ((402_000_000, 402_100_000), (41_299, 41_300), 2_000.0),
            ((402_000_000, 402_100_000), (30_000, 41_000), 1_000.0),
        ] {
            assert_eq!(
                minima.over(&at(lat, alt_ft)),
                expected,
                "{lat:?} {alt_ft:?}"
            );
        }
        // A larger minimum in the area is not given to a stretch beside it.
        let cfg = settings(1_000.0, &[volume(area, (0, 60_000), 1_500.0)]);
        let minima = ProbeMinima::of(&cfg);
        assert_eq!(minima.over(&at(here, (9_000, 9_000))), 1_500.0);
        let beside = (401_100_000, 401_200_000);
        assert_eq!(minima.over(&at(beside, (9_000, 9_000))), 1_000.0);
    }
}

/// A flight due east or west at 40 degrees north, on the 30-second grid.
#[derive(Clone, Copy, Debug)]
struct Leg {
    lat_e7: i32,
    lon_e7: i32,
    /// 1e-7 degree of longitude and feet in each 30 s.
    east: i32,
    climb: i32,
    alt_ft: i32,
}

fn fly(number: u32, leg: Leg) -> ProbeTrajectory {
    let mut out = ProbeTrajectory {
        gufi: [number as u8; 16],
        aircraft_address: number,
        centre: *b"KZNY",
        plan_id: *b"PLAN1\0\0\0\0\0\0\0",
        r95_mm: 0,
        state_ms: 1_000_000,
        sample_count: 41,
        no_rvsm: 0,
        coasting: 0,
        reserved_sample_count: [0; 4],
        time_ms: [0; PROBE_MAX_SAMPLES],
        lat_e7: [leg.lat_e7; PROBE_MAX_SAMPLES],
        lon_e7: [0; PROBE_MAX_SAMPLES],
        altitude_ft: [0; PROBE_MAX_SAMPLES],
    };
    for step in 0..41i32 {
        let at = step as usize;
        out.time_ms[at] = 1_000_000 + i64::from(step) * PROBE_MAX_GAP_MS;
        out.lon_e7[at] = leg.lon_e7 + leg.east * step;
        out.altitude_ft[at] = leg.alt_ft + leg.climb * step;
    }
    out
}

const LEVEL: Leg = Leg {
    lat_e7: 400_000_000,
    lon_e7: -900_000_000,
    east: 0,
    climb: 0,
    alt_ft: 42_000,
};

/// The probe's first loss, seconds from the start, in either order of the two flights.
fn first_loss_s(cfg: &CaConfig, a: Leg, b: Leg) -> Option<f64> {
    let minima = ProbeMinima::of(cfg);
    let (a, b) = (fly(1, a), fly(2, b));
    let (out, _) = probe_pair_counting_skips(&a, &b, &minima);
    let (turned, _) = probe_pair_counting_skips(&b, &a, &minima);
    assert_eq!(out.first_loss_ms, turned.first_loss_ms);
    assert_eq!(out, probe_pair_unskipped(&a, &b, &minima));
    (out.first_loss_ms != NO_PROBE_TIME_MS)
        .then(|| (out.first_loss_ms - 1_000_000) as f64 / 1_000.0)
}

// Two flights one above the other for the whole horizon. The larger minimum holds while either is
// in the upper volume, and for the whole of the 30 s segment in which one enters it.
// REQ: OA-REG-073
#[test]
fn a_pair_is_judged_by_the_upper_volume_while_either_flight_is_in_it() {
    let cfg = settings(1_000.0, &[volume(WORLD, (41_300, 60_000), 2_000.0)]);
    let leg = |alt_ft: i32, climb: i32| Leg {
        alt_ft,
        climb,
        ..LEVEL
    };
    for (a, b, expected) in [
        (leg(42_000, 0), leg(43_500, 0), Some(0.0)),
        (leg(42_000, 0), leg(44_000, 0), None),
        (leg(40_300, 0), leg(41_500, 0), Some(0.0)),
        (leg(39_500, 0), leg(41_000, 0), None),
        // Both climb 100 ft a segment, 1,500 ft apart: the upper is at 41,200 ft at 60 s and at
        // 41,300 ft at 90 s, so the segment from 60 s is the first at 2,000 ft.
        (leg(39_500, 100), leg(41_000, 100), Some(60.0)),
        // Both descend out of it: in loss from the start.
        (leg(40_000, -100), leg(41_500, -100), Some(0.0)),
    ] {
        assert_eq!(first_loss_s(&cfg, a, b), expected, "{a:?} {b:?}");
    }
    // A minimum below 1,000 ft in the preset does not lower the probe's.
    let low = settings(300.0, &[]);
    assert_eq!(first_loss_s(&low, leg(9_000, 0), leg(9_900, 0)), Some(0.0));
}

// A volume between the two flights, where neither is, holds their midpoint: 2,000 ft, as conflict
// alert gives it, also of two flights on either side of the antimeridian.
// REQ: OA-REG-073
#[test]
fn a_volume_at_the_midpoint_alone_gives_the_pair_its_minimum() {
    let cfg = settings(1_000.0, &[volume(WORLD, (41_000, 41_100), 2_000.0)]);
    let at = |lon_e7: i32, alt_ft: i32| Leg {
        lon_e7,
        alt_ft,
        ..LEVEL
    };
    let west = LEVEL.lon_e7;
    assert_eq!(
        first_loss_s(&cfg, at(west, 40_300), at(west, 41_800)),
        Some(0.0)
    );
    assert_eq!(first_loss_s(&cfg, at(west, 40_600), at(west, 42_000)), None);
    let (east, west) = (at(1_799_900_000, 40_300), at(-1_799_900_000, 41_800));
    assert_eq!(first_loss_s(&cfg, east, west), Some(0.0));
}

/// Metres between two positions near latitude 40, on a sphere of the ellipsoid's larger radius at
/// that latitude, so never under the ellipsoid's by more than a few parts in a thousand.
fn apart_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (north, east) = (a.0 - b.0, (a.1 - b.1) * oa_ieee::sqrt(0.587));
    oa_ieee::sqrt(north * north + east * east) * 1e-7 * 111_700.0
}

// Random pairs about FL 410 under random volumes. Skipping a segment never changes the result, a
// loss at 1,000 ft everywhere is still one and no later, and whenever the pair is inside 5 NM and
// inside the minimum conflict alert would give its places at that instant, looked up here by
// conflict alert's own function, the probe has a loss by then.
// REQ: OA-REG-073, OA-REG-074
#[test]
fn the_probe_finds_every_loss_by_the_minima_conflict_alert_gives_along_the_way() {
    let mut rng = Lcg(0x5e9a_0002);
    let (mut losses, mut new, mut clear, mut skipping) = (0u32, 0u32, 0u32, 0u32);
    for round in 0..6_000 {
        let cfg = rng.settings();
        let minima = ProbeMinima::of(&cfg);
        let mut leg = |lon_e7: i32, east: (i64, i64)| Leg {
            lat_e7: rng.int(399_600_000, 400_400_000),
            lon_e7: lon_e7 + rng.int(-400_000, 400_000),
            east: rng.int(east.0, east.1),
            climb: rng.int(-3, 3) * 100,
            alt_ft: rng.int(38_500, 43_500),
        };
        // Head-on from 1.6 degrees apart, or in trail and side by side.
        let (a, b) = if round % 2 == 0 {
            (
                leg(-908_000_000, (400_000, 900_000)),
                leg(-892_000_000, (-900_000, -400_000)),
            )
        } else {
            (
                leg(-900_000_000, (300_000, 320_000)),
                leg(-900_000_000, (300_000, 320_000)),
            )
        };
        let (a, b) = (fly(1, a), fly(2, b));
        let (out, skipped) = probe_pair_counting_skips(&a, &b, &minima);
        assert_eq!(out, probe_pair_unskipped(&a, &b, &minima), "round {round}");
        assert_ne!(out.status, ProbeStatus::Unavailable);
        skipping += u32::from(skipped > 0);
        let (uniform, _) = probe_pair_counting_skips(&a, &b, &ProbeMinima::UNIFORM);
        if uniform.status == ProbeStatus::Loss {
            assert!(out.status == ProbeStatus::Loss, "round {round}: lost");
            assert!(out.first_loss_ms <= uniform.first_loss_ms, "round {round}");
        }
        match out.status {
            ProbeStatus::Loss => losses += 1,
            _ => clear += 1,
        }
        new += u32::from(out.status != uniform.status);
        // Ten instants in each segment, up to the first loss.
        'pair: for segment in 0..40usize {
            for tenth in 0..10 {
                let share = f64::from(tenth) / 10.0;
                let place = |t: &ProbeTrajectory| {
                    let mix = |v: &[i32]| {
                        f64::from(v[segment]) * (1.0 - share) + f64::from(v[segment + 1]) * share
                    };
                    // To a millionth of a foot, so that a level flight stays at its altitude.
                    let alt_ft = oa_ieee::round(mix(&t.altitude_ft) * 1e6) / 1e6;
                    (mix(&t.lat_e7), mix(&t.lon_e7), alt_ft)
                };
                let now_ms = a.time_ms[segment] + i64::from(tenth) * PROBE_MAX_GAP_MS / 10;
                if out.status == ProbeStatus::Loss && out.first_loss_ms <= now_ms {
                    break 'pair;
                }
                let (pa, pb) = (place(&a), place(&b));
                if apart_m((pa.0, pa.1), (pb.0, pb.1)) >= PROBE_HORIZONTAL_M - 50.0 {
                    continue;
                }
                let looked_up = |p: (f64, f64, f64)| (p.0 as i32, p.1 as i32, Some(p.2));
                let mid = (
                    (pa.0 + pb.0) / 2.0,
                    (pa.1 + pb.1) / 2.0,
                    (pa.2 + pb.2) / 2.0,
                );
                let own = [looked_up(pa), looked_up(pb)];
                let (_, minimum) = pair_minima_over(&cfg, looked_up(mid), own, false);
                assert!(
                    (pa.2 - pb.2).abs() >= minimum - 0.01,
                    "round {round}: {pa:?} {pb:?} under {minimum} ft at {now_ms}, probe {out:?}"
                );
            }
        }
    }
    assert!(losses > 1_000 && clear > 1_000, "{losses} {clear}");
    assert!(new > 200 && skipping > 1_000, "{new} {skipping}");
}
