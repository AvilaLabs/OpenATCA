//! Test oracle of the loss by the minima of a later place (`ahead`): the look-ahead walked in small
//! steps, each place looked up by itself in the volumes, from the text of OA-CA-008 and OA-CA-070 and
//! without the parts, boxes and spans of the live rule. `cycle_oracle` holds every loss it uses
//! against it. The two share the lookup of one place (`volume_minima`), the ranges of an unknown rate
//! (`track_ranges`) and the inverse of the projection. Every value below is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use alloc::vec::Vec;
use core::cell::Cell;
use std::thread_local;

use oa_geo::aeqd::unproject;
use oa_safety::geom::polygon_new;

use crate::ahead::{tall_band, widest_in_reach, Loss, Pair};
use crate::cycle::track_ranges;
use crate::cycle_equiv::{both, config, cut_about, track, vol, Lcg};
use crate::cycle_oracle::mid_lon;
use crate::solve::{rate_range_bound, Prediction};
use crate::types::{
    Area, CaConfig, CaTrack, CycleStats, Volume, AIRBORNE, FIVE_NM_M, F_SEP_INELIGIBLE,
    NO_REPORT_RATE,
};
use crate::volume::{volume_minima, widest_minima};

/// The step of the walk, seconds. A loss shorter than it can be missed here, never invented.
const STEP_S: f64 = 0.5;

/// What the pairs checked on a thread had.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    /// A loss by the minima of where the pair is only, or by both at the same time.
    present: u32,
    /// One that is earlier by the minima of its own place, and one there only by those.
    earlier: u32,
    added: u32,
    /// Of `earlier` and `added`, those whose altitudes have an unknown rate, so a range each is in; and of
    /// these the ones whose minima none of the rates tried has.
    ranged: u32,
    /// Of the others, those in loss in height only as one with an aged altitude is held to be (OA-CA-065).
    held: u32,
    untried: u32,
    /// Pairs in loss at a time of the walk before the loss found, but not for the half second after it.
    brief: u32,
}

thread_local! {
    static COUNTS: Cell<Counts> = const { Cell::new(Counts {
        present: 0,
        earlier: 0,
        added: 0,
        ranged: 0,
        held: 0,
        untried: 0,
        brief: 0,
    }) };
}

/// The live rule's loss of the pair, whose minima now are `present` and whose prediction by those
/// is `by_present`, after it is held against the walk:
/// - it is no later than either's, but that a loss of the walk shorter than half a second can be passed
///   over, and is current only when the pair is in loss now;
/// - with no rate unknown of a known altitude, the pair is in loss by the minima it gives, those of the places it
///   is at, at some time in the half second from it;
/// - with one unknown, so it is by the largest minima that any of 33 rates over its range gives where the two
///   are near enough in height to be in loss, but for a few that none of those rates finds (2 of 646).
pub(crate) fn checked_loss(
    pair: &Pair<'_>,
    present: (f64, f64),
    by_present: Option<Prediction>,
) -> Option<Loss> {
    let [a, b] = pair.tracks;
    let ineligible = (a.flags | b.flags) & F_SEP_INELIGIBLE != 0;
    let leaves = [a, b].iter().any(|o| o.range_ends_ds > 0);
    let widest = widest_minima(&pair.st.cfg, ineligible || leaves);
    // The bound the live cycle gives it; the walk goes by the one that holds everywhere.
    let bound = widest_in_reach(pair.st, (a, b), present.1, tall_band(&pair.st.cfg), widest);
    let loss = pair.loss(present, bound, &mut CycleStats::default());
    if let Some(p) = by_present {
        let loss = loss.unwrap();
        assert!(
            loss.p.ttl_s <= p.ttl_s && loss.p.now == p.now,
            "{loss:?} {p:?}"
        );
        assert_eq!(
            (loss.p.h_miss_m, loss.p.v_miss_ft.to_bits()),
            (p.h_miss_m, p.v_miss_ft.to_bits())
        );
    }
    if present == widest {
        assert_eq!(loss.map(|l| l.p.ttl_s), by_present.map(|p| p.ttl_s));
        return loss;
    }
    let steps = (pair.st.look_ahead_s / STEP_S) as u32;
    let lost = |t: f64| in_loss_at(pair, present, widest, t, false);
    let ttl_s = loss.map_or(f64::INFINITY, |l| l.p.ttl_s);
    let before = (0..=steps)
        .map(|n| f64::from(n) * STEP_S)
        .take_while(|t| t + 1.0e-6 < ttl_s);
    for t in before.filter(|t| lost(*t)) {
        let lasts = (1..=10).all(|k| lost(t + f64::from(k) * STEP_S / 10.0));
        assert!(!lasts, "{ttl_s} walked {t} {a:?} {b:?}");
        COUNTS.with(|c| {
            let brief = c.get().brief + 1;
            c.set(Counts { brief, ..c.get() });
        });
    }
    let Some(found) = loss else {
        return loss;
    };
    let mut counts = COUNTS.get();
    if found.present_loss_s.is_none() && by_present.is_some() {
        counts.present += 1;
        COUNTS.set(counts);
        return loss;
    }
    assert_eq!(found.present_loss_s, by_present.map(|p| p.ttl_s));
    assert!(found.minima != present && !found.p.now, "{found:?}");
    let known = [a, b]
        .iter()
        .all(|o| o.alt_ft.is_nan() || o.vrate_fpm.is_finite());
    if by_present.is_some() {
        counts.earlier += 1;
    } else {
        counts.added += 1;
    }
    let ttl = found.p.ttl_s;
    // A thousandth of a second on, where the start of a loss is judged, and to the end of a step.
    let after = || core::iter::once(ttl + 0.001).chain((0..=51).map(|n| ttl + f64::from(n) * 0.01));
    assert!(after().any(|t| apart_m(pair, t) <= found.minima.0 + pair.allowance.0));
    if known {
        let there = |held: bool| {
            after().any(|t| {
                let own = |o: &CaTrack| altitude_at(o, f64::from(o.vrate_fpm), t);
                let z = [a, b].map(|o| Some(own(o)).filter(|z| z.is_finite()));
                in_loss_at(pair, present, widest, t, held)
                    && minima_at(pair, present, t, z) == found.minima
            })
        };
        assert!(there(true), "no such loss: {found:?} {a:?} {b:?}");
        counts.held += u32::from(!there(false));
    } else {
        counts.ranged += 1;
        let there = [0.001, 0.1, 0.25, 0.5].iter().any(|dt| {
            let (largest, lost) = over_the_rates(pair, present, widest, ttl + dt);
            lost && largest == found.minima
        });
        counts.untried += u32::from(!there);
    }
    COUNTS.set(counts);
    loss
}

fn apart_m(pair: &Pair<'_>, t: f64) -> f64 {
    let ((vix, viy), (vjx, vjy)) = pair.motion.velocities;
    let (x, y) = pair.motion.second;
    oa_math::hypot(x + (vjx - vix) * t, y + (vjy - viy) * t)
}

fn altitude_at(o: &CaTrack, rate_fpm: f64, t: f64) -> f64 {
    f64::from(o.alt_ft) + rate_fpm * t / 60.0
}

/// The largest minima at the two aircraft and their midpoint `t` seconds on, at these altitudes, and
/// not under `present`, nor under 5 NM when either is out of range by then.
fn minima_at(
    pair: &Pair<'_>,
    present: (f64, f64),
    t: f64,
    altitudes: [Option<f64>; 2],
) -> (f64, f64) {
    let ((vix, viy), (vjx, vjy)) = pair.motion.velocities;
    let (x, y) = pair.motion.second;
    let frame = &pair.motion.frame;
    let a = unproject(frame, vix * t, viy * t).unwrap();
    let b = unproject(frame, x + vjx * t, y + vjy * t).unwrap();
    let held = |k: usize| {
        let now = f64::from(pair.tracks[k].alt_ft);
        altitudes[k].map(|z| if z < 0.0 { z.max(now.min(0.0)) } else { z })
    };
    let (za, zb) = (held(0), held(1));
    let out = |o: &&CaTrack| o.range_ends_ds > 0 && t >= f64::from(o.range_ends_ds) / 10.0;
    let present = if pair.tracks.iter().any(out) {
        (present.0.max(FIVE_NM_M), present.1)
    } else {
        present
    };
    let middle = za.zip(zb).map(|(p, q)| (p + q) / 2.0);
    [
        (a.0, a.1, za),
        (b.0, b.1, zb),
        ((a.0 + b.0) / 2.0, mid_lon(a.1, b.1), middle),
    ]
    .iter()
    .fold(present, |m, (lat, lon, z)| {
        let e7 = |deg: f64| (deg * 1.0e7).round() as i32;
        let n = volume_minima(&pair.st.cfg, e7(*lat), e7(*lon), *z);
        (m.0.max(n.0), m.1.max(n.1))
    })
}

/// Whether the pair is in loss `t` seconds on by the minima there, at any of nine rates over the
/// range of a rate that is unknown. With `held`, a pair of known rates with an aged altitude that has been in loss in
/// height is so to the end of the look-ahead, as the live rule holds it.
fn in_loss_at(
    pair: &Pair<'_>,
    present: (f64, f64),
    widest: (f64, f64),
    t: f64,
    held: bool,
) -> bool {
    let apart = apart_m(pair, t);
    if apart >= widest.0 + pair.allowance.0 {
        return false;
    }
    let [a, b] = pair.tracks;
    let ranges = track_ranges(pair.motion.vrate_bound_fpm, (a, b));
    let altitudes = |o: &CaTrack, (lo, hi): (f64, f64)| -> Vec<Option<f64>> {
        if o.alt_ft.is_nan() {
            alloc::vec![None]
        } else if o.vrate_fpm.is_nan() {
            (0..=8)
                .map(|k| Some(altitude_at(o, lo + (hi - lo) * f64::from(k) / 8.0, t)))
                .collect()
        } else {
            alloc::vec![Some(altitude_at(o, f64::from(o.vrate_fpm), t))]
        }
    };
    let moved_ft = rate_range_bound(
        (a.alt_ft, b.alt_ft),
        (a.vrate_fpm, b.vrate_fpm),
        (a.alt_age_ds, b.alt_age_ds),
        ranges,
        crate::cycle::track_drift((a, b)),
    )
    .map_or(0.0, |(_, _, moved)| moved);
    let of_b = altitudes(b, ranges.1);
    // The least height between the two so far.
    let aged = held && moved_ft > 0.0 && a.vrate_fpm.is_finite() && b.vrate_fpm.is_finite();
    let apart_ft = |p: f64, q: f64| {
        let now = f64::from(a.alt_ft) - f64::from(b.alt_ft);
        match (aged, now * (p - q) <= 0.0) {
            (false, _) => (p - q).abs(),
            (true, true) => 0.0,
            (true, false) => (p - q).abs().min(now.abs()),
        }
    };
    altitudes(a, ranges.0).iter().any(|za| {
        of_b.iter().any(|zb| {
            let height = za.zip(*zb).map_or(0.0, |(p, q)| apart_ft(p, q) - moved_ft);
            if height >= widest.1 + pair.allowance.1 {
                return false;
            }
            let (h_m, v_ft) = minima_at(pair, present, t, [*za, *zb]);
            apart < h_m + pair.allowance.0 && height < v_ft + pair.allowance.1
        })
    })
}

/// The largest minima, each by itself, over 33 rates of each aircraft whose rate is unknown, of those that bring
/// the two near enough in height to be in loss by the widest, `t` seconds on; and whether the pair, at some of the rates, is
/// in loss by them, in height at some time up to then.
fn over_the_rates(
    pair: &Pair<'_>,
    present: (f64, f64),
    widest: (f64, f64),
    t: f64,
) -> ((f64, f64), bool) {
    let [a, b] = pair.tracks;
    let ranges = track_ranges(pair.motion.vrate_bound_fpm, (a, b));
    let moved_ft = rate_range_bound(
        (a.alt_ft, b.alt_ft),
        (a.vrate_fpm, b.vrate_fpm),
        (a.alt_age_ds, b.alt_age_ds),
        ranges,
        crate::cycle::track_drift((a, b)),
    )
    .map_or(0.0, |(_, _, moved)| moved);
    // The altitudes at which a band begins or ends, for the aircraft and for the midpoint with one of known rate, and
    // those just near enough to it.
    let bands = pair.st.cfg.volumes.iter().take(pair.st.cfg.n_volumes);
    let ends: Vec<f64> = bands
        .flat_map(|v| [f64::from(v.alt_lo_ft), f64::from(v.alt_hi_ft)])
        .flat_map(|e| [e - 0.01, e, e + 0.01])
        .collect();
    let rates = |o: &CaTrack, other: &CaTrack, (lo, hi): (f64, f64)| -> Vec<Option<f64>> {
        if o.alt_ft.is_nan() {
            alloc::vec![None]
        } else if o.vrate_fpm.is_nan() {
            let at = |k| lo + (hi - lo) * f64::from(k) / 32.0;
            let level = altitude_at(other, f64::from(other.vrate_fpm), t);
            let reach = widest.1 + pair.allowance.1 + moved_ft - 0.01;
            let with_other = ends.iter().map(|e| 2.0 * e - level);
            let near = [level - reach, level + reach];
            let altitudes = ends.iter().copied().chain(with_other).chain(near);
            let exact = altitudes.map(|z| (z - f64::from(o.alt_ft)) * 60.0 / t);
            let inside = exact.filter(|rate| (lo..=hi).contains(rate));
            (0..=32).map(at).chain(inside).map(Some).collect()
        } else {
            alloc::vec![Some(f64::from(o.vrate_fpm))]
        }
    };
    let apart_ft = |ra: f64, rb: f64, t: f64| altitude_at(a, ra, t) - altitude_at(b, rb, t);
    let of_b = rates(b, a, ranges.1);
    let over = |reach_ft: f64| {
        let (mut largest, mut least_ft) = (present, f64::INFINITY);
        for ra in rates(a, b, ranges.0) {
            for rb in &of_b {
                if let Some((p, q)) = ra.zip(*rb) {
                    let (first, now) = (apart_ft(p, q, 0.0), apart_ft(p, q, t));
                    if now.abs() - moved_ft >= reach_ft {
                        continue;
                    }
                    let least = if first * now <= 0.0 {
                        0.0
                    } else {
                        first.abs().min(now.abs())
                    };
                    least_ft = least_ft.min(least - moved_ft);
                } else {
                    least_ft = 0.0;
                }
                let z = [
                    ra.map(|r| altitude_at(a, r, t)),
                    rb.map(|r| altitude_at(b, r, t)),
                ];
                let m = minima_at(pair, present, t, z);
                largest = (largest.0.max(m.0), largest.1.max(m.1));
            }
        }
        (largest, least_ft)
    };
    // With no rate near enough any more, a pair held in loss for an aged altitude is so at every rate.
    let near = over(widest.1 + pair.allowance.1);
    let (largest, least_ft) = if near.1.is_finite() {
        near
    } else {
        over(f64::INFINITY)
    };
    let lost =
        apart_m(pair, t) < largest.0 + pair.allowance.0 && least_ft < largest.1 + pair.allowance.1;
    (largest, lost)
}

/// A configuration about `(lat, lon)` whose volumes, boxes and triangles, cut through [`traffic`]:
/// for every other one the bands start at sea level. In some the second area begins where the first ends,
/// and the fourth is over the third, with the same minima.
fn cut_scene(g: &mut Lcg, (lat, lon): (f64, f64)) -> CaConfig {
    let mut c = config();
    cut_about(g, &mut c, |g| {
        let east = lon + g.range(-0.2, 0.2);
        (lat + g.range(-0.2, 0.2), east.min(179.99))
    });
    let low = g.below(2) == 0;
    for v in c.volumes.iter_mut().take(5) {
        if low {
            (v.alt_lo_ft, v.alt_hi_ft) = (0, g.range(1_000.0, 4_000.0) as i32);
        }
        if g.below(3) == 0 {
            let mut corner = |east: f64, north: f64| {
                let (n, e) = (north + g.range(-0.1, 0.1), east + g.range(-0.1, 0.1));
                let lon = (lon + e).clamp(-180.0, 180.0);
                (((lat + n) * 1.0e7) as i32, (lon * 1.0e7) as i32)
            };
            let corners = [corner(-0.2, -0.1), corner(0.2, -0.1), corner(0.0, 0.2)];
            if let Ok(polygon) = polygon_new(&corners) {
                v.area = Area::Polygon(polygon);
            }
        }
    }
    if g.below(3) == 0 {
        let first = c.volumes[0];
        if let Area::Box {
            lat_min_e7,
            lat_max_e7,
            lon_min_e7,
            lon_max_e7,
        } = first.area
        {
            // One that ends at the antimeridian has nothing beside it.
            let width = (lon_max_e7 - lon_min_e7).min(1_800_000_000i32.saturating_sub(lon_max_e7));
            c.volumes[1] = Volume {
                area: Area::Box {
                    lat_min_e7,
                    lat_max_e7,
                    lon_min_e7: lon_max_e7 - i32::from(width == 0),
                    lon_max_e7: lon_max_e7 + width,
                },
                ..first
            };
            c.n_volumes = c.n_volumes.max(2);
        }
        let third = c.volumes[2];
        c.volumes[3] = Volume {
            alt_lo_ft: third.alt_hi_ft,
            alt_hi_ft: third.alt_hi_ft + 1_000,
            ..third
        };
    }
    c
}

/// Aircraft within 0.35 degree of `(lat, lon)` in the volumes of a [`cut_scene`] and about them, some
/// with a rate, an altitude or both unknown or aged.
fn traffic(g: &mut Lcg, c: &CaConfig, (lat, lon): (f64, f64)) -> Vec<CaTrack> {
    let low = c.volumes[0].alt_lo_ft == 0;
    (1..=16)
        .map(|addr| {
            let (dy, dx) = (g.range(-0.35, 0.35), g.range(-0.35, 0.35));
            let mut east = lon + dx;
            if east.abs() > 180.0 {
                east -= 360.0 * east.signum();
            }
            let mut o = track(g, lat + dy, east, addr, true);
            o.ground = AIRBORNE;
            o.r95_m = g.range(0.0, 300.0) as f32;
            if low && o.alt_ft.is_finite() {
                o.alt_ft = g.range(-300.0, 3_500.0) as f32;
            }
            if g.below(8) == 0 {
                o.flags |= F_SEP_INELIGIBLE;
            }
            if addr % 5 == 0 {
                // Out of range after 35, 70 or 105 s.
                o.range_ends_ds = 70 * addr as u16;
            }
            if g.below(6) == 0 {
                o.vrate_fpm = f32::NAN;
            }
            if g.below(6) == 0 {
                (o.alt_age_ds, o.bound_fpm) = (g.range(1.0, 100.0) as u16, 600);
            }
            if g.below(3) == 0 {
                o.report_rate_q4 = g.range(-500.0, 500.0) as i16;
                assert!(o.report_rate_q4 != NO_REPORT_RATE);
            }
            o
        })
        .collect()
}

// Derivation: both cycles run over pairs that cross the edges of areas and bands, at the equator, in
// middle and high latitudes and over the antimeridian, some of which touch, and `cycle_oracle` holds every loss against
// the walk of this file ([`checked_loss`]), then every alert against the live cycle's.
// REQ: OA-CA-070, OA-CA-008, OA-CA-011
#[test]
fn a_pair_that_crosses_an_area_is_lost_where_a_dense_walk_loses_it() {
    COUNTS.set(Counts::default());
    for seed in 0..1_500u64 {
        let mut g = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let lat = [0.0, 41.0, -65.0, 78.0][(seed % 4) as usize];
        let lon = if seed % 5 == 0 { 180.0 } else { -88.0 };
        let c = cut_scene(&mut g, (lat, lon));
        both(&c, &traffic(&mut g, &c, (lat, lon)));
    }
    let n = COUNTS.get();
    assert!(
        n.present > 5_000 && n.earlier > 300 && n.added > 800 && n.ranged > 200,
        "{n:?}"
    );
    assert!(n.brief * 100 < n.earlier + n.added, "{n:?}");
    assert!(n.untried * 100 < n.ranged, "{n:?}");
}

/// The alerts of one cycle of the pair on a 3 NM square of half a degree about 0 N 0 E, up to 10,000 ft,
/// over 5 NM: the time to loss and the horizontal minimum of each.
fn on_the_square(pair: [CaTrack; 2]) -> Vec<(f64, f64)> {
    on_a_square((0, 10_000), 1_000.0, pair)
}

/// The same with the square's band and vertical minimum.
fn on_a_square(band_ft: (i32, i32), v_ft: f64, pair: [CaTrack; 2]) -> Vec<(f64, f64)> {
    let mut c = config();
    c.default_volume = vol(FIVE_NM_M, 1_000.0);
    c.n_volumes = 1;
    c.volumes[0] = Volume {
        area: Area::Box {
            lat_min_e7: -2_500_000,
            lat_max_e7: 2_500_000,
            lon_min_e7: -2_500_000,
            lon_max_e7: 2_500_000,
        },
        alt_lo_ft: band_ft.0,
        alt_hi_ft: band_ft.1,
        ..vol(5_556.0, v_ft)
    };
    let (run, _) = both(&c, &pair);
    let alerts = crate::ca_open(&run.st).iter();
    alerts
        .map(|a| (f64::from(a.ttl_first_s), f64::from(a.h_eff_m)))
        .collect()
}

/// Whether a loss found at `ttl_s` is the one at `edge_s`: at most a tenth of a second early, with 0.2 s for the metres of a degree.
fn at_edge(ttl_s: f64, edge_s: f64) -> bool {
    (edge_s - 0.3..edge_s + 0.2).contains(&ttl_s)
}

/// A level aircraft of radius zero at `(north, east)` metres of 0 N 0 E.
pub(crate) fn at(
    addr: u32,
    (north, east): (f64, f64),
    (v_north, v_east): (f32, f32),
    alt_ft: f32,
) -> CaTrack {
    // A degree at the equator: 110,574 m of latitude and 111,320 m of longitude.
    let mut o = track(
        &mut Lcg(1),
        north / 110_574.0,
        east / 111_320.0,
        addr,
        false,
    );
    (o.vel_north_mps, o.vel_east_mps) = (v_north, v_east);
    (o.r95_m, o.alt_ft, o.vrate_fpm) = (0.0, alt_ft, 0.0);
    (o.flags, o.ground) = (0, AIRBORNE);
    o
}

// Derivation: abreast 7 km apart and eastbound at 200 m/s, the pair is 17,830 m from the area's east
// edge (0.25 degree, 27,830 m): over 3 NM apart in it, and under 5 NM outside it from 89.15 s on. The
// second aircraft is 1 km ahead in the second case, so at the edge 5 s sooner. A pair that turns back
// before the edge, or is in the area for the whole look-ahead, has no alert, and one under 3 NM apart
// has its alert now as before.
// REQ: OA-CA-070
#[test]
fn the_time_to_loss_is_when_the_first_of_the_pair_is_out_of_the_area() {
    let east =
        |addr, ahead: f64, north: f64, v| at(addr, (north, 10_000.0 + ahead), (0.0, v), 5_000.0);
    let alerts = on_the_square([east(1, 0.0, 0.0, 200.0), east(2, 0.0, 7_000.0, 200.0)]);
    assert_eq!(alerts.len(), 1);
    assert!(
        at_edge(alerts[0].0, 89.15) && alerts[0].1 == FIVE_NM_M,
        "{alerts:?}"
    );
    let alerts = on_the_square([east(1, 0.0, 0.0, 200.0), east(2, 1_000.0, 7_000.0, 200.0)]);
    assert!(at_edge(alerts[0].0, 84.15), "{alerts:?}");
    let slow = on_the_square([east(1, 0.0, 0.0, 140.0), east(2, 0.0, 7_000.0, 140.0)]);
    assert_eq!(slow, []);
    let near = on_the_square([east(1, 0.0, 0.0, 200.0), east(2, 0.0, 5_000.0, 200.0)]);
    assert_eq!(near, [(0.0, 5_556.0)]);
}

// Derivation: the pair of the test above, over the middle of the area and slow, so in it for the
// whole look-ahead. Descending at 3,000 ft/min from 2,000 ft it is at sea level after 40 s; the area's
// floor is there, and landing is not leaving it, so there is no alert. Climbing at 3,000 ft/min from
// 7,000 ft it leaves by the ceiling at 60 s. A second aircraft of unknown rate can be out of the area
// above 10,000 ft, but not within 1,000 ft of one level at 5,000, so there is no alert either; it is one
// when the first is level at 9,500.
// REQ: OA-CA-070, OA-CA-064
#[test]
fn a_descent_to_land_does_not_leave_the_area_and_a_climb_does() {
    let pair = |alt_ft: f32, rates: [f32; 2]| {
        let mut both = [
            at(1, (0.0, 0.0), (0.0, 20.0), alt_ft),
            at(2, (7_000.0, 0.0), (0.0, 20.0), alt_ft),
        ];
        (both[0].vrate_fpm, both[1].vrate_fpm) = (rates[0], rates[1]);
        both
    };
    assert_eq!(on_the_square(pair(2_000.0, [-3_000.0; 2])), []);
    let climb = on_the_square(pair(7_000.0, [3_000.0; 2]));
    assert!(at_edge(climb[0].0, 60.0), "{climb:?}");
    assert_eq!(on_the_square(pair(5_000.0, [0.0, f32::NAN])), []);
    assert_eq!(on_the_square(pair(9_500.0, [0.0, f32::NAN])).len(), 1);
}

// Derivation: level at 5,000 and 6,500 ft, 2 km abreast, eastbound at 200 m/s and 10 km short of the
// area's west edge, the pair is 1,500 ft apart: clear of the 1,000 ft over it. The area has 2,000 ft in
// a band about their mean altitude only, 5,750 ft, where neither aircraft comes: their midpoint is in it
// after 50 s. In a band above both nothing is.
// REQ: OA-CA-070, OA-CA-008
#[test]
fn a_band_that_only_the_midpoint_comes_to_counts() {
    let pair = [5_000.0, 6_500.0].map(|alt_ft| {
        let north = f64::from(alt_ft - 5_000.0) * 4.0 / 3.0;
        at(
            1 + u32::from(alt_ft > 5_000.0),
            (north, -37_830.0),
            (0.0, 200.0),
            alt_ft,
        )
    });
    let between = on_a_square((5_700, 5_800), 2_000.0, pair);
    assert_eq!(between.len(), 1);
    assert!(at_edge(between[0].0, 50.0), "{between:?}");
    assert_eq!(on_a_square((7_000, 9_000), 2_000.0, pair), []);
}

// Derivation: two 3 NM areas share an edge, side by side and then one above the other. Every place the
// pair comes to in the look-ahead is in one of them, and it stays 7 km (3.8 NM) apart, so it is never lost.
// REQ: OA-CA-070, OA-CA-008
#[test]
fn a_pair_that_goes_from_one_area_into_the_next_that_touches_it_is_not_lost() {
    const EDGE: i32 = 2_500_000;
    let area = |west, east, (lo, hi): (i32, i32)| Volume {
        area: Area::Box {
            lat_min_e7: -EDGE,
            lat_max_e7: EDGE,
            lon_min_e7: west,
            lon_max_e7: east,
        },
        alt_lo_ft: lo,
        alt_hi_ft: hi,
        ..vol(5_556.0, 1_000.0)
    };
    let alerts = |volumes: [Volume; 2], pair: [CaTrack; 2]| {
        let mut c = config();
        c.default_volume = vol(FIVE_NM_M, 1_000.0);
        c.n_volumes = 2;
        c.volumes[..2].copy_from_slice(&volumes);
        let (run, _) = both(&c, &pair);
        let open = crate::ca_open(&run.st).iter();
        open.map(|a| (a.ttl_first_s, a.h_eff_m)).collect::<Vec<_>>()
    };
    let low = (0, 10_000);
    let level = |addr, north| at(addr, (north, -10_000.0), (0.0, 200.0), 5_000.0);
    let beside = [area(-EDGE, 0, low), area(0, EDGE, low)];
    assert_eq!(alerts(beside, [level(1, 0.0), level(2, 7_000.0)]), []);
    let climbing = |addr, north| {
        let mut o = at(addr, (north, -2_000.0), (0.0, 20.0), 9_510.0);
        o.vrate_fpm = 1_000.0;
        o
    };
    let above = [area(-EDGE, EDGE, low), area(-EDGE, EDGE, (10_000, 18_000))];
    assert_eq!(alerts(above, [climbing(1, 0.0), climbing(2, 7_000.0)]), []);
}

// Derivation: a 3 NM triangle whose long edge runs south-west to north-east through 0 N 0 E. The pair flies
// parallel to that edge, one aircraft 200 m inside it and the other 7 km further in: never outside, never lost.
// REQ: OA-CA-070, OA-CA-008
#[test]
fn a_pair_that_flies_along_a_slanted_edge_inside_its_area_is_not_lost() {
    let corner = |north: f64, east: f64| {
        (
            (north / 110_574.0 * 1.0e7) as i32,
            (east / 111_320.0 * 1.0e7) as i32,
        )
    };
    let corners = [
        corner(-4.0e4, -4.0e4),
        corner(4.0e4, -4.0e4),
        corner(4.0e4, 4.0e4),
    ];
    let mut c = config();
    c.default_volume = vol(FIVE_NM_M, 1_000.0);
    c.n_volumes = 1;
    c.volumes[0] = Volume {
        area: Area::Polygon(polygon_new(&corners).unwrap()),
        alt_lo_ft: 0,
        alt_hi_ft: 10_000,
        ..vol(5_556.0, 1_000.0)
    };
    let s = core::f64::consts::FRAC_1_SQRT_2;
    let v = (200.0 * s) as f32;
    let inside = |addr, by_m: f64| {
        at(
            addr,
            ((by_m - 12_000.0) * s, (-by_m - 12_000.0) * s),
            (v, v),
            5_000.0,
        )
    };
    let (run, _) = both(&c, &[inside(1, 200.0), inside(2, 7_200.0)]);
    let open: Vec<_> = crate::ca_open(&run.st)
        .iter()
        .map(|a| a.ttl_first_s)
        .collect();
    assert_eq!(open, []);
}

/// Prints the time of one pair in a cycle, microseconds, at the most work it can be: 32 polygons of 32
/// vertices, all on one line that the pair flies along 10 m inside the last of them, so that every part
/// meets an edge and the look-ahead is gone through in steps, with rates known and not; and with boxes, for a pair on either side of the antimeridian. Against the same with one
/// minimum everywhere, where nothing ahead is looked at. For a measurement, not a check.
#[test]
#[ignore = "a timing"]
fn the_time_of_a_pair_with_the_most_places_to_look_at() {
    let corner = |along: f64, off: f64| {
        let s = core::f64::consts::FRAC_1_SQRT_2;
        let (north, east) = ((along + off) * s, (along - off) * s);
        (
            (north / 110_574.0 * 1.0e7) as i32,
            (east / 111_320.0 * 1.0e7) as i32,
        )
    };
    // Along the line from -60 to 60 km, then back over a bow on one side of it.
    let polygon = |side: f64, far: i32| {
        let far = (1..=far).map(|k| {
            let along = 60_000.0 - 120_000.0 * (f64::from(k) - 0.5) / f64::from(far);
            let bow = 1.0 - (along / 60_000.0) * (along / 60_000.0);
            corner(along, side * (20_000.0 + 20_000.0 * bow))
        });
        let line = [corner(-60_000.0, 0.0), corner(60_000.0, 0.0)];
        let corners: Vec<_> = line.into_iter().chain(far).collect();
        Area::Polygon(polygon_new(&corners).unwrap())
    };
    // `n` areas, the last of them the pair's, each with `far` corners off the line.
    let areas = |n: usize, far: i32| {
        let mut c = config();
        c.default_volume = vol(FIVE_NM_M, 1_000.0);
        c.n_volumes = n;
        let (other, own) = (polygon(-1.0, far), polygon(1.0, far));
        for (k, v) in c.volumes.iter_mut().enumerate() {
            *v = Volume {
                area: if k + 1 == n { own } else { other },
                alt_lo_ft: 0,
                alt_hi_ft: 10_000 + k as i32,
                ..vol(5_556.0, 1_000.0)
            };
        }
        c
    };
    // Boxes in the band of latitude of a pair on either side of the antimeridian, each in one of the last two.
    let boxes = |n: usize| {
        let mut c = areas(n, 1);
        for (k, v) in (0..).zip(c.volumes.iter_mut().take(n)) {
            let (west, east) = match n as i32 - k {
                1 => (0, 180),
                2 => (-180, 0),
                _ => (k, k + 1),
            };
            v.area = Area::Box {
                lat_min_e7: -10_000_000,
                lat_max_e7: 10_000_000,
                lon_min_e7: west * 10_000_000,
                lon_max_e7: east * 10_000_000,
            };
        }
        c
    };
    let half_way = 179.99 * 111_320.0;
    let astride = [(1, 0.0, half_way), (2, 7_000.0, -half_way)]
        .map(|(addr, north, east)| at(addr, (north, east), (200.0, 0.0), 5_000.0));
    let s = core::f64::consts::FRAC_1_SQRT_2;
    let v = (200.0 * s) as f32;
    let inside = |addr, off: f64, rate: f32| {
        let mut o = at(
            addr,
            ((off - 12_000.0) * s, (-off - 12_000.0) * s),
            (v, v),
            5_000.0,
        );
        o.vrate_fpm = rate;
        o
    };
    for (name, rate, n, far) in [
        ("known", 0.0, 32, 30),
        ("unknown", f32::NAN, 32, 30),
        ("known", 0.0, 32, 1),
        ("known", 0.0, 4, 30),
        ("known", 0.0, 1, 30),
        ("known", 0.0, 1, 1),
        ("known", 0.0, 32, 0),
    ] {
        let (c, rows) = if far > 0 {
            let rows = [inside(1, 10.0, rate), inside(2, 7_010.0, rate)];
            (areas(n, far), rows)
        } else {
            (boxes(n), astride)
        };
        let mut same = c;
        same.default_volume = vol(5_556.0, 1_000.0);
        let [(us, work), (without, _)] = [&c, &same].map(|c| {
            let runs = (0..200).map(|_| crate::cycle_equiv::live_us(c, &rows));
            runs.fold((f64::INFINITY, 0), |best, run| (best.0.min(run.0), run.1))
        });
        use std::io::Write;
        // Past the test harness, which keeps what `println` writes.
        let _ = writeln!(
            std::io::stderr(),
            "PAIR-WORST {n} areas of {} corners (2: boxes), rate {name}: {us:.1} us, {without:.1} without, work {work}, {:.2} ns a unit",
            far + 2,
            (us - without) * 1.0e3 / work as f64,
        );
    }
}

// Derivation: 3 NM everywhere, and level aircraft 7 km apart abreast, both at 20 m/s: over 3 NM apart and
// under 5. When one will be out of range 40 s from now the pair is lost by 5 NM then, and by the first
// of the two when both will be; when neither will be, and when the end is past the look-ahead, never.
// REQ: OA-CA-089, OA-CA-070
#[test]
fn a_pair_is_lost_by_five_miles_when_the_first_of_it_is_out_of_range() {
    let mut c = config();
    (c.default_volume, c.n_volumes) = (vol(5_556.0, 1_000.0), 0);
    let lost = |ends: [u16; 2]| {
        let mut pair = [1, 2].map(|addr| {
            let north = f64::from(addr - 1) * 7_000.0;
            at(addr, (north, 0.0), (0.0, 20.0), 5_000.0)
        });
        (pair[0].range_ends_ds, pair[1].range_ends_ds) = (ends[0], ends[1]);
        let (run, _) = both(&c, &pair);
        let alerts = crate::ca_open(&run.st).iter();
        alerts
            .map(|a| (f64::from(a.ttl_first_s), f64::from(a.h_eff_m)))
            .collect::<Vec<_>>()
    };
    for (ends, at_s) in [([400, 0], 40.0), ([0, 400], 40.0), ([400, 300], 30.0)] {
        let alerts = lost(ends);
        assert_eq!(alerts.len(), 1, "{ends:?}");
        assert!(at_edge(alerts[0].0, at_s), "{ends:?} {alerts:?}");
        assert_eq!(alerts[0].1, FIVE_NM_M);
    }
    assert_eq!(lost([0, 0]), []);
    let look_ahead_ds = (c.look_ahead_ns / 100_000_000) as u16;
    assert_eq!(lost([look_ahead_ds + 1, 0]), []);
}
