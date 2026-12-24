//! Test reference of the conflict-alert cycle: what one cycle must have done to the open alerts, worked
//! out from the rows by looking at every pair of tracks, with no grid, budget, order or cache. Test
//! only. `cycle_equiv` holds the live cycle against it.
//!
//! Written here from the requirements, apart from the live cycle: which rows count, that every pair is
//! looked at, the minima of a pair (OA-CA-008, OA-CA-070), the rule for an area inhibit (OA-CA-035,
//! [`area_ids`]) and what an alert keeps from one cycle to the next (OA-CA-011). It reads the live cycle's
//! own tracks, each held in full against the rows ([`usable`]). Shared with it, so that
//! a fault there is not found here: how far apart two tracks can be and still meet (`exact_radius`), the prediction (`predict_pair`) with the ranges of an unknown rate,
//! the projection, the pair and group controls, and the writing of a receipt. The loss by the minima of
//! a later place is the live rule's, each held against a walk of its own (`ahead_oracle`).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use alloc::vec;
use alloc::vec::Vec;

use oa_geo::aeqd::{frame_new, project, try_frame_from_true_velocity_at, unproject, Frame};
use oa_safety::inhibit::{
    alert_control_suppress, inhibit_log_pair, inhibits_slice, AlertCandidate, InhibitTable,
    Suppressors, CONTROL_LOOKUP_WORK_MAX, INHIBIT_CAP,
};
use oa_safety::net::NetId;

use crate::ahead::Pair;
use crate::ahead_oracle::checked_loss;
use crate::area_hide::Motion;
use crate::cycle::{aged_known, predict_pair, track_drift, track_ranges, Seen};
use crate::grid::exact_radius;
use crate::solve::{rate_range_bound, Vertical};
use crate::standing::LostBy;
use crate::state::CaState;
use crate::types::{
    Alert, CaConfig, CaTrack, AF_ALT_UNKNOWN, AF_COAST, AF_IDENTITY_UNCONFIRMED, AF_RADAR_ONLY,
    AF_RATE_UNKNOWN, AF_SUPPRESSED, AF_UNCERTAIN, COAST_V_ALLOWANCE_FT, FIVE_NM_M, F_COAST,
    F_IDENTITY_UNCONFIRMED, F_R95_CLAMPED, F_RADAR_ONLY, F_SEP_INELIGIBLE, F_UNCERTAIN,
    F_UNSCANNED, MAX_ABS_ALT_FT, MAX_ABS_VRATE_FPM, ON_GROUND,
};
use crate::volume::volume_minima;

/// The rows a cycle uses, by address: of the rows whose every value is in its range the first
/// `max_tracks`, less those whose address another of them has too. Each is as given, but that a 95 %
/// radius out of its range is the cap, and marked, and that a row cannot bring a mark of the cycle's own.
pub(crate) fn usable(c: &CaConfig, rows: &[CaTrack]) -> Vec<CaTrack> {
    let within = |v: f32, limit: f64| v.is_nan() || f64::from(v).abs() <= limit;
    let mut used: Vec<&CaTrack> = rows
        .iter()
        .filter(|o| {
            let speed = oa_math::hypot(f64::from(o.vel_east_mps), f64::from(o.vel_north_mps));
            o.lat_deg.abs() <= 90.0
                && o.lon_deg.abs() <= 180.0
                && speed <= c.max_speed_mps
                && within(o.alt_ft, MAX_ABS_ALT_FT)
                && within(o.vrate_fpm, MAX_ABS_VRATE_FPM)
        })
        .take(c.max_tracks)
        .collect();
    used.sort_by_key(|o| o.addr);
    let twins = |o: &CaTrack| used.iter().filter(|p| p.addr == o.addr).count() > 1;
    let held = |o: &CaTrack| {
        let mut o = *o;
        o.flags &= !(F_R95_CLAMPED | F_UNSCANNED);
        let r = f64::from(o.r95_m);
        if !(r >= 0.0 && r <= c.r95_cap_m) {
            o.r95_m = c.r95_cap_m as f32;
            o.flags |= F_R95_CLAMPED;
        }
        o
    };
    used.iter().filter(|o| !twins(o)).map(|o| held(o)).collect()
}

/// What a cycle must find of its pairs.
#[derive(Default)]
pub(crate) struct Found {
    /// The pairs in conflict, in address order.
    pub(crate) conflicts: Vec<(u32, u32, Seen)>,
    /// The pairs, by their numbers in the cycle's rows, that are within reach of a conflict.
    pub(crate) near: Vec<(u32, u32)>,
}

/// Every pair of the tracks `st` was left with by a cycle at `t_ns`, `before` being the alerts that
/// were open before it. The receipts of what the inhibits hide go to `inhibits`, a table like the one
/// the cycle was given.
pub(crate) fn every_pair(
    st: &CaState,
    before: &[Alert],
    t_ns: i64,
    mut inhibits: Option<&mut InhibitTable>,
) -> Found {
    let mut found = Found::default();
    for (i, oi) in st.obs.iter().enumerate() {
        let frame = frame_new(oi.lat_deg, oi.lon_deg);
        for (j, oj) in st.obs.iter().enumerate().skip(i + 1) {
            let second = project(&frame, oj.lat_deg, oj.lon_deg);
            // Two tracks farther apart than they can close in the look-ahead are never in conflict; the
            // radius has a margin over that for the chart.
            let apart_m = oa_math::hypot(second.0, second.1);
            if apart_m.is_nan() || apart_m > exact_radius(st, i, j).unwrap() {
                continue;
            }
            found.near.push((i as u32, j as u32));
            if oi.ground == ON_GROUND || oj.ground == ON_GROUND {
                continue;
            }
            let open = before
                .iter()
                .find(|a| (a.addr_a, a.addr_b) == (oi.addr, oj.addr));
            let table = inhibits.as_deref_mut();
            if let Some(seen) = conflict(st, [oi, oj], (frame, second), t_ns, open, table) {
                found.conflicts.push((oi.addr, oj.addr, seen));
            }
        }
    }
    found
}

/// The conflict of one pair, the second at `second` in the frame of the first, or none.
fn conflict(
    st: &CaState,
    [oi, oj]: [&CaTrack; 2],
    (frame, second): (Frame, (f64, f64)),
    t_ns: i64,
    open: Option<&Alert>,
    inhibits: Option<&mut InhibitTable>,
) -> Option<Seen> {
    let velocity = |o: &CaTrack, (x, y): (f64, f64)| {
        let (east, north) = (f64::from(o.vel_east_mps), f64::from(o.vel_north_mps));
        try_frame_from_true_velocity_at(&frame, x, y, east, north)
    };
    let motion = Motion {
        frame,
        second,
        velocities: (velocity(oi, (0.0, 0.0))?, velocity(oj, second)?),
        vrate_bound_fpm: st.cfg.vrate_bound_fpm,
    };
    let lat_e7 = oa_ieee::round((oi.lat_deg + oj.lat_deg) / 2.0 * 1.0e7) as i32;
    let lon_e7 = oa_ieee::round(mid_lon(oi.lon_deg, oj.lon_deg) * 1.0e7) as i32;
    let present = pair_volume_minima(&st.cfg, oi, oj, lat_e7, lon_e7);
    let coasting = [oi, oj].map(|o| o.flags & (F_COAST | F_UNCERTAIN) != 0);
    let added_ft = coasting.iter().filter(|c| **c).count() as f64 * COAST_V_ALLOWANCE_FT;
    let r95_m = f64::from(oi.r95_m) + f64::from(oj.r95_m);
    let limits = (present.0 + r95_m, present.1 + added_ft);
    let alt_known = oi.alt_ft.is_finite() && oj.alt_ft.is_finite();
    let rate_known = oi.vrate_fpm.is_finite() && oj.vrate_fpm.is_finite();
    let aged = aged_known(oi) || aged_known(oj);
    let vert = (alt_known && rate_known && !aged).then(|| Vertical {
        dz_ft: f64::from(oj.alt_ft) - f64::from(oi.alt_ft),
        dvz_fps: (f64::from(oj.vrate_fpm) - f64::from(oi.vrate_fpm)) / 60.0,
        v_eff_ft: limits.1,
    });
    let bounded = rate_range_bound(
        (oi.alt_ft, oj.alt_ft),
        (oi.vrate_fpm, oj.vrate_fpm),
        (oi.alt_age_ds, oj.alt_age_ds),
        track_ranges(st.cfg.vrate_bound_fpm, (oi, oj)),
        track_drift((oi, oj)),
    );
    let pair = Pair {
        st,
        tracks: [oi, oj],
        motion: &motion,
        vert: vert.as_ref(),
        allowance: (r95_m, added_ft),
    };
    let ((vix, viy), (vjx, vjy)) = motion.velocities;
    let rel = (second, (vjx - vix, vjy - viy));
    let by_present = predict_pair(st, (oi, oj), rel, limits, vert.as_ref());
    let loss = checked_loss(&pair, present, by_present)?;
    let mut flags = match (alt_known, rate_known) {
        (false, _) => AF_ALT_UNKNOWN,
        (true, false) => AF_RATE_UNKNOWN,
        (true, true) => 0,
    };
    for (track, alert) in [
        (F_COAST, AF_COAST),
        (F_UNCERTAIN, AF_UNCERTAIN),
        (F_RADAR_ONLY, AF_RADAR_ONLY),
        (F_IDENTITY_UNCONFIRMED, AF_IDENTITY_UNCONFIRMED),
    ] {
        if (oi.flags | oj.flags) & track != 0 {
            flags |= alert;
        }
    }
    let limited = vert.is_some() || bounded.is_some();
    let mut seen = Seen {
        t_ns,
        p: loss.p,
        h_now_m: oa_math::hypot(second.0, second.1),
        h_eff_m: loss.minima.0 + r95_m,
        v_eff_ft: if limited {
            loss.minima.1 + added_ft
        } else {
            f64::NAN
        },
        alt_ft: (f64::from(oi.alt_ft) + f64::from(oj.alt_ft)) / 2.0,
        lat_e7,
        lon_e7,
        flags,
        ground_either: false,
        area_shown: 0,
        by: if by_present.is_some() {
            LostBy::Now
        } else {
            LostBy::Later
        },
    };
    if let Some(table) = inhibits {
        let ((vi, vj), origin) = (motion.velocities, (0.0, 0.0));
        let moving = [(*oi, origin, vi), (*oj, second, vj)];
        let mut spots = vec![pair_spots(&st.cfg, &frame, &moving, 0.0, true)];
        spots.extend(loss_spots(&pair, &moving, present));
        if hidden(table, [oi, oj], &mut seen, open, &spots) {
            seen.flags |= AF_SUPPRESSED;
        }
    }
    Some(seen)
}

/// The horizontal and vertical minima of a pair of tracks whose midpoint is `lat_e7`, `lon_e7`,
/// written apart from the cycle's: both start at the midpoint's and are raised to those of the
/// volume each track itself is in, then the horizontal one to 5 NM when either track may not have
/// less (OA-CA-008, OA-CA-070).
fn pair_volume_minima(
    cfg: &CaConfig,
    a: &CaTrack,
    b: &CaTrack,
    lat_e7: i32,
    lon_e7: i32,
) -> (f64, f64) {
    let mean = (f64::from(a.alt_ft) + f64::from(b.alt_ft)) / 2.0;
    let (mut horizontal, mut vertical) =
        volume_minima(cfg, lat_e7, lon_e7, Some(mean).filter(|m| m.is_finite()));
    for o in [a, b] {
        let lat = oa_ieee::round(o.lat_deg * 1.0e7) as i32;
        let lon = oa_ieee::round(o.lon_deg * 1.0e7) as i32;
        let altitude = f64::from(o.alt_ft);
        let (wide, tall) = volume_minima(cfg, lat, lon, Some(altitude).filter(|z| z.is_finite()));
        if wide > horizontal {
            horizontal = wide;
        }
        if tall > vertical {
            vertical = tall;
        }
    }
    let five = FIVE_NM_M;
    if (a.flags | b.flags) & F_SEP_INELIGIBLE != 0 && !cfg.development_settings && horizontal < five
    {
        horizontal = five;
    }
    (horizontal, vertical)
}

/// Midpoint of two longitudes, degrees, across the antimeridian.
pub(crate) fn mid_lon(a: f64, b: f64) -> f64 {
    let mut d = b - a;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    let m = a + d / 2.0;
    if m > 180.0 {
        m - 360.0
    } else if m < -180.0 {
        m + 360.0
    } else {
        m
    }
}

/// A track, with its place and its velocity in the pair's frame.
type Moving = (CaTrack, (f64, f64), (f64, f64));

/// Where the pair's loss is with the vertical limit and with each lesser one, down to that no coasting
/// adds to, and where the later loss by the minima `present` of now is with each: none for a loss now.
fn loss_spots(pair: &Pair<'_>, moving: &[Moving; 2], present: (f64, f64)) -> Vec<Vec<Spot>> {
    let ((vix, viy), (vjx, vjy)) = pair.motion.velocities;
    let rel = (pair.motion.second, (vjx - vix, vjy - viy));
    let mut spots = Vec::new();
    let mut added_ft = pair.allowance.1;
    while added_ft >= 0.0 {
        let pair = Pair {
            allowance: (pair.allowance.0, added_ft),
            ..*pair
        };
        let limits = (present.0 + pair.allowance.0, present.1 + added_ft);
        let vert = pair.vert.map(|v| Vertical {
            v_eff_ft: limits.1,
            ..*v
        });
        let tracks = (pair.tracks[0], pair.tracks[1]);
        let q = predict_pair(pair.st, tracks, rel, limits, vert.as_ref());
        let first = checked_loss(&pair, present, q).map(|l| l.p);
        let later = q.filter(|q| first.is_some_and(|f| f.ttl_s < q.ttl_s));
        spots.extend([first, later].into_iter().flatten().map(|q| match q.now {
            true => Vec::new(),
            false => pair_spots(&pair.st.cfg, &pair.motion.frame, moving, q.ttl_s, false),
        }));
        added_ft -= COAST_V_ALLOWANCE_FT;
    }
    spots
}

/// Whether an area that holds every one of `spots`, or a pair or group control, hides the alert. The
/// first of them are of the pair now and the others of one predicted loss each, none for a loss now.
fn hidden(
    table: &mut InhibitTable,
    [oi, oj]: [&CaTrack; 2],
    seen: &mut Seen,
    existing: Option<&Alert>,
    spots: &[Vec<Spot>],
) -> bool {
    let place = |s: &Spot| (s.lat_e7, s.lon_e7, s.band.map(|(z, _)| z));
    let (a, b, middle) = (
        place(&spots[0][0]),
        place(&spots[0][1]),
        place(&spots[0][2]),
    );
    let candidate = AlertCandidate {
        net: NetId::ConflictAlert,
        addr_a: oi.addr,
        addr_b: oj.addr,
        alert_start_ns: existing.map_or(seen.t_ns, |a| a.start_ns),
        lat_e7: middle.0,
        lon_e7: middle.1,
        alt_ft: middle.2,
        own: [a, b],
        now_ns: seen.t_ns,
        control_work_budget: CONTROL_LOOKUP_WORK_MAX,
    };
    let area = area_ids(
        table,
        &spots.iter().flatten().collect::<Vec<_>>(),
        seen.t_ns,
    );
    let mut hides = false;
    let before = existing.map_or(0, |a| a.area_shown);
    let second = seen.t_ns / 1_000_000_000;
    if area.count == 0 {
        // Out of every area: once an area has hidden the alert, or would have by one of the losses,
        // the second is kept.
        let would = spots[1..].iter().any(|loss| {
            let both: Vec<_> = spots[0].iter().chain(loss).collect();
            area_ids(table, &both, seen.t_ns).count > 0
        });
        seen.area_shown = if before == 0 && !would {
            0
        } else {
            (second + 2) as u32
        };
    } else if before >= 2 && second < i64::from(before) - 2 + REHIDE_S {
        // Held again, but not yet for long enough: still shown.
        seen.area_shown = before;
    } else {
        seen.area_shown = 1;
        hides = true;
        inhibit_log_pair(table, &candidate, &area);
    }
    hides |= alert_control_suppress(table, &candidate).unwrap();
    hides
}

/// The requirement's wait before an alert is hidden again, seconds, not taken from the live rule.
const REHIDE_S: i64 = 60;

/// A place an area has to hold, with the lowest and highest altitude there, feet; `None` when an
/// altitude is unknown or there is no such place.
struct Spot {
    lat_e7: i32,
    lon_e7: i32,
    band: Option<(i32, i32)>,
}

fn spot(lat: f64, lon: f64, (lo, hi): (f64, f64)) -> Spot {
    Spot {
        lat_e7: oa_ieee::round(lat * 1.0e7) as i32,
        lon_e7: oa_ieee::round(lon * 1.0e7) as i32,
        band: (lo.is_finite() && hi.is_finite())
            .then(|| (oa_ieee::round(lo) as i32, oa_ieee::round(hi) as i32)),
    }
}

/// The two aircraft and their midpoint `after_s` seconds on, each aircraft with its place and
/// velocity in `frame`; the places now are the tracks' own.
fn pair_spots(
    cfg: &CaConfig,
    frame: &Frame,
    moving: &[Moving; 2],
    after_s: f64,
    now: bool,
) -> Vec<Spot> {
    let ranges = track_ranges(cfg.vrate_bound_fpm, (&moving[0].0, &moving[1].0));
    let mut at = Vec::new();
    for ((o, (x, y), (vx, vy)), unknown) in moving.iter().zip([ranges.0, ranges.1]) {
        let place = if now {
            Some((o.lat_deg, o.lon_deg))
        } else {
            unproject(frame, x + vx * after_s, y + vy * after_s)
        };
        let Some((lat, lon)) = place else {
            return vec![Spot {
                lat_e7: 0,
                lon_e7: 0,
                band: None,
            }];
        };
        let rates = if o.vrate_fpm.is_nan() {
            unknown
        } else {
            (f64::from(o.vrate_fpm), f64::from(o.vrate_fpm))
        };
        let z = f64::from(o.alt_ft);
        let alts = if now {
            (z, z)
        } else {
            (z + rates.0 * after_s / 60.0, z + rates.1 * after_s / 60.0)
        };
        at.push((lat, lon, alts));
    }
    let (a, b) = (at[0], at[1]);
    let middle = (
        (a.0 + b.0) / 2.0,
        mid_lon(a.1, b.1),
        ((a.2 .0 + b.2 .0) / 2.0, (a.2 .1 + b.2 .1) / 2.0),
    );
    [a, b, middle].iter().map(|m| spot(m.0, m.1, m.2)).collect()
}

/// The conflict-alert areas in force at `t_ns` that hold every spot over its whole band.
fn area_ids(table: &InhibitTable, spots: &[&Spot], t_ns: i64) -> Suppressors {
    let mut out = Suppressors {
        count: 0,
        ids: [0; INHIBIT_CAP],
    };
    for area in inhibits_slice(table) {
        if area.net != NetId::ConflictAlert || t_ns < area.start_ns || t_ns >= area.end_ns {
            continue;
        }
        let outside = spots.iter().any(|s| match s.band {
            None => true,
            Some((lo, hi)) => {
                lo < area.alt_low_ft
                    || hi > area.alt_high_ft
                    || !winds_round(&area.area, i128::from(s.lon_e7), i128::from(s.lat_e7))
            }
        });
        if !outside {
            out.ids[out.count as usize] = area.id;
            out.count += 1;
        }
    }
    out
}

/// Whether the polygon winds round the point, which is on none of its edges: the winding number,
/// where the live rule counts the edges a ray crosses.
fn winds_round(p: &oa_safety::geom::Polygon, x: i128, y: i128) -> bool {
    let n = usize::from(p.n);
    let at = |k: usize| (i128::from(p.lon_e7[k % n]), i128::from(p.lat_e7[k % n]));
    let mut turns = 0i32;
    for k in 0..n {
        let ((x0, y0), (x1, y1)) = (at(k), at(k + 1));
        let side = (x1 - x0) * (y - y0) - (x - x0) * (y1 - y0);
        let (left, right) = (x0.min(x1), x0.max(x1));
        let (low, high) = (y0.min(y1), y0.max(y1));
        if side == 0 && (left..=right).contains(&x) && (low..=high).contains(&y) {
            return false;
        }
        if y0 <= y && y < y1 && side > 0 {
            turns += 1;
        } else if y1 <= y && y < y0 && side < 0 {
            turns -= 1;
        }
    }
    turns != 0
}
