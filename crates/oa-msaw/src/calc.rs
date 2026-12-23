//! The arithmetic at the core of the net: the predicted vertical path, the floor at a point and
//! the decision that a predicted altitude is below it. Core (pure). The proofs at the end hold
//! for the bounds stated on [`crate::MAX_LOOK_AHEAD_S`], [`crate::MAX_ABS_ALT_FT`] and
//! [`crate::MAX_ABS_VRATE_FPM`].

use crate::types::{
    Corridor, CorridorHit, FloorKind, FloorSample, Grade, MsawConfig, SamplePoint, CK_APPROACH,
    CK_DEPARTURE, CK_RUNWAY, FLOOR_NONE, KB_APPROACH, KB_DEPARTURE, KB_RUNWAY, MAX_ABS_ALT_FT,
    MAX_ABS_LAT_DEG, MAX_ABS_VRATE_FPM, MAX_CLEARANCE_FT, MAX_FLOOR_FT, MAX_RADIUS_M,
};

/// Metres per degree of latitude (mean radius 6,371,008.8 m).
pub(crate) const M_PER_DEG: f64 = 111_194.926_644_558_74;
pub(crate) const RAD_PER_DEG: f64 = 0.017_453_292_519_943_295;
/// Feet and whole numbers beyond this are held to it before they become an `i32`.
const I32_HOLD: f64 = 1.0e9;

/// The altitude predicted at `t_s` seconds, in a straight line at the track's vertical rate:
/// feet. For the bounds above the result is finite (proved).
pub fn predicted_alt_ft(alt_ft: f64, vrate_fpm: f64, t_s: f64) -> f64 {
    alt_ft + vrate_fpm / 60.0 * t_s
}

/// The lowest the straight-line altitude gets over `[t0_s, t1_s]`: the altitude is linear, so it
/// is at one end.
pub fn lowest_alt_ft(alt_ft: f64, vrate_fpm: f64, t0_s: f64, t1_s: f64) -> f64 {
    oa_math::min_f64(
        predicted_alt_ft(alt_ft, vrate_fpm, t0_s),
        predicted_alt_ft(alt_ft, vrate_fpm, t1_s),
    )
}

/// Whole feet rounded down (a predicted altitude is conservative when it is low), held to
/// `+-1e9`. A NaN gives the lowest value, so it can only raise an alert.
// E8: the value is held within the i32 range first, so the cast does not truncate.
#[allow(clippy::cast_possible_truncation)]
pub fn alt_floor_ft(x: f64) -> i32 {
    if x.is_nan() {
        return i32::MIN;
    }
    oa_math::clamp_f64(oa_ieee::floor(x), -I32_HOLD, I32_HOLD) as i32
}

/// A degree as 1e-7 degrees, rounded, held to the range of the coordinate.
// E8: the value is held within the i32 range first, so the cast does not truncate.
#[allow(clippy::cast_possible_truncation)]
pub fn deg_to_e7(x: f64) -> i32 {
    oa_math::clamp_f64(oa_ieee::round(x * 1.0e7), -1.8e9, 1.8e9) as i32
}

/// A longitude in degrees carried across the antimeridian: a value past 180 comes back west of
/// the line and a value before -180 east of it, by whole turns of 360. A value inside `[-180, 180]`
/// is returned as it is, so 180 and -180 both stay as given. A value that is not finite is
/// returned as it is (the caller's clamp holds it).
pub fn wrap_lon_deg(lon: f64) -> f64 {
    if !lon.is_finite() || (-180.0..=180.0).contains(&lon) {
        return lon;
    }
    lon - 360.0 * oa_ieee::ceil((lon - 180.0) / 360.0)
}

/// The difference of two longitudes in 1e-7 degree by the shorter way round, `to - from`: across
/// the antimeridian a point at -179.99 is 0.02 degree east of one at 179.99, not 359.98 west of it
/// (OA-MSAW-093). A difference inside half a turn is the plain one.
pub fn lon_diff_e7(to: i32, from: i32) -> f64 {
    const TURN_E7: f64 = 3.6e9;
    let d = f64::from(to) - f64::from(from);
    if d > TURN_E7 / 2.0 {
        d - TURN_E7
    } else if d < -TURN_E7 / 2.0 {
        d + TURN_E7
    } else {
        d
    }
}

/// The alert floor at a point and what set it. `hit` is what the corridors say of the point (`None`
/// outside every corridor whose whole query circle holds it, see [`corridor_hit_at`]). `None`
/// when the point has no terrain or obstacle coverage (rule 1): no floor is invented.
///
/// Outside the corridors the floor is the higher of terrain plus its clearance (the point's own
/// where an area sets one, else the configuration's) and the obstacle top plus its clearance; the
/// chart altitude is not a floor anywhere. Inside a corridor it is the higher of the surface, if the
/// corridor has one, and terrain or the obstacle top plus the corridor's clearance.
pub fn floor_of(
    s: &FloorSample,
    hit: Option<CorridorHit>,
    cfg: &MsawConfig,
) -> Option<(i32, FloorKind)> {
    if s.terrain_ft == FLOOR_NONE || !s.obstacle_covered {
        return None;
    }
    // A sample that [`with_airport_area`] has resolved holds its area's clearance and no ceiling:
    // the clearance then applies to obstacles as it does to terrain.
    let in_area = s.apt_clearance_ft != FLOOR_NONE && s.apt_ceiling_ft == FLOOR_NONE;
    let (tc, oc) = match hit {
        Some(h) => (h.clearance_ft, h.clearance_ft),
        None => (
            if s.gtm_clearance_ft == FLOOR_NONE {
                cfg.terrain_clearance_ft
            } else {
                s.gtm_clearance_ft
            },
            if in_area {
                s.apt_clearance_ft
            } else {
                cfg.obstacle_clearance_ft
            },
        ),
    };
    let mut best = (s.terrain_ft.saturating_add(tc), FloorKind::Terrain);
    if s.obstacle_ft != FLOOR_NONE {
        let o = s.obstacle_ft.saturating_add(oc);
        if o > best.0 {
            best = (o, FloorKind::Obstacle);
        }
    }
    if let Some(a) = hit.and_then(|h| h.surface_ft) {
        if a > best.0 {
            best = (a, FloorKind::Procedure);
        }
    }
    // A clearance the adaptation sets for an area (not the airport area's) is a lower bound inside
    // a corridor too: a deliberate site setting is never undercut.
    if hit.is_some() && s.gtm_clearance_ft != FLOOR_NONE && !in_area {
        let g = s.terrain_ft.saturating_add(s.gtm_clearance_ft);
        if g > best.0 {
            best = (g, FloorKind::Terrain);
        }
    }
    Some(best)
}

/// The sample with the airport terminal area's clearance in place of the general one: where an area
/// holds the point, no `gtm_clearance` line does, and the lowest predicted altitude of the span is
/// below the area's ceiling. Never an inhibit: the floor stays terrain and obstacles plus the
/// area's clearance, the same for both. The returned sample marks the area as applied by dropping
/// its ceiling.
pub fn with_airport_area(s: &FloorSample, low_ft: i32) -> FloorSample {
    if s.gtm_clearance_ft == FLOOR_NONE
        && s.apt_clearance_ft != FLOOR_NONE
        && s.apt_ceiling_ft != FLOOR_NONE
        && low_ft < s.apt_ceiling_ft
    {
        FloorSample {
            gtm_clearance_ft: s.apt_clearance_ft,
            apt_ceiling_ft: FLOOR_NONE,
            ..*s
        }
    } else {
        *s
    }
}

/// How a track's altitude is used, from its age.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AltUse {
    /// Judged as it is.
    Fresh,
    /// Stale within the hold: judged at an extrapolated altitude, and said so.
    Extrapolated,
    /// Past the hold: not monitored, and said so, never read as clear.
    Lost,
}

/// The use of an altitude of age `age_s` (NaN: unknown, fresh) with the limits `max_s` and `hold_s`.
pub fn altitude_use(age_s: f32, max_s: f64, hold_s: f64) -> AltUse {
    let a = f64::from(age_s);
    if a > hold_s {
        AltUse::Lost
    } else if a > max_s {
        AltUse::Extrapolated
    } else {
        AltUse::Fresh
    }
}

/// The altitude a track is judged at after `age_s` seconds without a new measurement: the altitude
/// carried on at its vertical rate if that is a descent, never a climb. An unknown rate (NaN) is
/// carried on as a descent of [`UNKNOWN_RATE_DESCENT_FPM`], the conservative side.
pub fn extrapolated_alt_ft(alt_ft: f64, vrate_fpm: f64, age_s: f64) -> f64 {
    let vr = if vrate_fpm.is_nan() {
        -UNKNOWN_RATE_DESCENT_FPM
    } else {
        vrate_fpm
    };
    oa_math::min_f64(alt_ft, predicted_alt_ft(alt_ft, vr, age_s))
}

/// The descent a stale altitude of unknown rate is carried on at, feet per minute.
pub const UNKNOWN_RATE_DESCENT_FPM: f64 = 1000.0;

/// How many standard deviations of the tracker's vertical rate the predicted descent is taken
/// below the rate.
pub const RATE_SIGMA_MARGIN: f64 = 2.0;

/// The vertical rate a track is predicted on, feet per minute (negative is a descent): the worst
/// (lowest) of
/// - the tracker's rate less [`RATE_SIGMA_MARGIN`] standard deviations (`sd_fps`, feet per second),
///   and, when the tracker does not know its rate (`known` false) or gives none (NaN), at most a
///   descent of [`UNKNOWN_RATE_DESCENT_FPM`]; and
/// - the aircraft's own reported descent less its margin (`own_fpm`, from [`crate::OwnRate`]),
///   when that is a descent. A reported climb or level rate never raises the prediction.
///
/// The result is held within the bound of [`MAX_ABS_VRATE_FPM`]. The caller flags the track
/// [`crate::F_RATE_UNKNOWN`] when `known` is false.
pub fn conservative_vrate_fpm(
    rate_fpm: f64,
    sd_fps: f64,
    known: bool,
    own_fpm: Option<i32>,
) -> f32 {
    let sd_fpm = if sd_fps.is_finite() {
        sd_fps * 60.0
    } else {
        0.0
    };
    let tracker = if rate_fpm.is_finite() {
        rate_fpm - RATE_SIGMA_MARGIN * sd_fpm
    } else {
        f64::NAN
    };
    let base = if known && tracker.is_finite() {
        tracker
    } else if tracker.is_finite() {
        oa_math::min_f64(tracker, -UNKNOWN_RATE_DESCENT_FPM)
    } else {
        -UNKNOWN_RATE_DESCENT_FPM
    };
    let worst = match own_fpm {
        Some(own) if own < 0 => {
            oa_math::min_f64(base, f64::from(crate::own_rate::margined_descent_fpm(own)))
        }
        _ => base,
    };
    oa_math::clamp_f64(worst, -MAX_ABS_VRATE_FPM, MAX_ABS_VRATE_FPM) as f32
}

/// How far from the pavement edge a point may be and still be over the runway, metres.
pub const PAVEMENT_MARGIN_M: f64 = 60.0;
/// True if a track can be landing: not climbing. Its vertical rate is known and not above zero,
/// and its altitude has not risen over the last 10 s (`change_10s_ft`, the altitude now less the
/// altitude 10 s before; NaN: not known, so not a landing).
pub fn not_climbing(vrate_known: bool, vrate_fpm: f64, change_10s_ft: f64) -> bool {
    vrate_known && vrate_fpm <= 0.0 && change_10s_ft.is_finite() && change_10s_ft <= 0.0
}

/// The runway elevation at a point, feet (rounded down), if the whole circle of `radius_m` around
/// it is over the pavement of the runway strip `c`: along the runway between its threshold and its
/// far end, and within the pavement half-width plus [`PAVEMENT_MARGIN_M`] of the centreline. The strip's wider margin gives
/// no landing. The elevation is interpolated along the runway between the elevations of its two
/// ends.
pub fn runway_elev_at(c: &Corridor, lat_e7: i32, lon_e7: i32, radius_m: f64) -> Option<i32> {
    if c.kind != CK_RUNWAY {
        return None;
    }
    let thr_lat = f64::from(c.thr_lat_e7) * 1.0e-7;
    let cos_lat = oa_math::cos(thr_lat * RAD_PER_DEG);
    let (sin_b, cos_b) = oa_math::sin_cos(c.out_bearing_deg * RAD_PER_DEG);
    let dy = f64::from(lat_e7.saturating_sub(c.thr_lat_e7)) * 1.0e-7 * M_PER_DEG;
    let dx = lon_diff_e7(lon_e7, c.thr_lon_e7) * 1.0e-7 * M_PER_DEG * cos_lat;
    let along = dx * sin_b + dy * cos_b;
    let signed = dx * cos_b - dy * sin_b;
    let across = if signed < 0.0 { -signed } else { signed };
    let run = c.length_m - c.land_from_m;
    if !(along.is_finite() && across.is_finite() && run > 0.0 && radius_m.is_finite())
        || radius_m < 0.0
        || along - radius_m < c.land_from_m
        || along + radius_m > c.length_m
        || across + radius_m > c.pave_half_m + PAVEMENT_MARGIN_M
    {
        return None;
    }
    let f = (along - c.land_from_m) / run;
    let e = f64::from(c.thr_elev_ft) + (f64::from(c.far_elev_ft) - f64::from(c.thr_elev_ft)) * f;
    Some(alt_floor_ft(e))
}

/// True if a predicted altitude is below the floor: a violation. Monotone: a higher floor never
/// removes one (proved).
pub fn violates(alt_ft: i32, floor_ft: i32) -> bool {
    alt_ft < floor_ft
}

/// Whole feet rounded up, held to `+-1e9` (a surface is conservative when it is high).
// E8: the value is held within the i32 range first, so the cast does not truncate.
#[allow(clippy::cast_possible_truncation)]
fn alt_ceil_ft(x: f64) -> i32 {
    if x.is_nan() {
        return i32::MAX;
    }
    oa_math::clamp_f64(oa_ieee::ceil(x), -I32_HOLD, I32_HOLD) as i32
}

/// What corridor `c` says of a query circle at (`lat_e7`, `lon_e7`) of `radius_m`: `Some` only if
/// the whole circle lies inside the corridor, then the corridor's clearance and its surface at
/// the circle's centre along the centreline, rounded up. An approach surface is the procedure's
/// own path, the threshold crossing height over the threshold elevation rising at the published
/// angle, lowered by the allowance; a runway surface is the threshold elevation; a departure
/// corridor has none. The circle is inside when its centre is at least
/// `radius_m` from every one of the four edges.
pub fn corridor_hit_ft(
    c: &Corridor,
    lat_e7: i32,
    lon_e7: i32,
    radius_m: f64,
    cfg: &MsawConfig,
) -> Option<CorridorHit> {
    corridor_hit_geom(c, &CorridorGeom::of(c), lat_e7, lon_e7, radius_m, cfg)
}

/// The values of a corridor that do not depend on the query: the same expressions on the same
/// inputs as [`corridor_hit_ft`] evaluated, so a hit computed from them is bit-identical. Built
/// once with the corridor index instead of on every lookup.
// A7.2: cold struct (one per corridor), size guard waived
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CorridorGeom {
    cos_lat: f64,
    sin_b: f64,
    cos_b: f64,
    /// The widening of the half-width along the corridor, and `sqrt(1 + k * k)`.
    k: f64,
    norm: f64,
    /// The tangent of the procedure's path angle.
    slope: f64,
}

impl CorridorGeom {
    pub fn of(c: &Corridor) -> Self {
        let thr_lat = f64::from(c.thr_lat_e7) * 1.0e-7;
        let cos_lat = oa_math::cos(thr_lat * RAD_PER_DEG);
        let (sin_b, cos_b) = oa_math::sin_cos(c.out_bearing_deg * RAD_PER_DEG);
        let k = (c.far_half_width_m - c.near_half_width_m) / c.length_m;
        Self {
            cos_lat,
            sin_b,
            cos_b,
            k,
            norm: oa_ieee::sqrt(1.0 + k * k),
            slope: oa_math::tan(c.path_angle_deg * RAD_PER_DEG),
        }
    }
}

/// [`corridor_hit_ft`] with the corridor's query-independent values given (`g` is
/// [`CorridorGeom::of`] of `c`).
pub fn corridor_hit_geom(
    c: &Corridor,
    g: &CorridorGeom,
    lat_e7: i32,
    lon_e7: i32,
    radius_m: f64,
    cfg: &MsawConfig,
) -> Option<CorridorHit> {
    let (cos_lat, sin_b, cos_b) = (g.cos_lat, g.sin_b, g.cos_b);
    let dy = f64::from(lat_e7.saturating_sub(c.thr_lat_e7)) * 1.0e-7 * M_PER_DEG;
    let dx = lon_diff_e7(lon_e7, c.thr_lon_e7) * 1.0e-7 * M_PER_DEG * cos_lat;
    let along = dx * sin_b + dy * cos_b;
    let across = dx * cos_b - dy * sin_b;
    let cross = if across < 0.0 { -across } else { across };
    if !(along.is_finite() && cross.is_finite() && radius_m >= 0.0) {
        return None;
    }
    if along < radius_m || c.length_m - along < radius_m {
        return None;
    }
    let half = c.near_half_width_m + g.k * along;
    let side = (half - cross) / g.norm;
    if side.is_nan() || side < radius_m {
        return None;
    }
    Some(match c.kind {
        CK_DEPARTURE => CorridorHit {
            surface_ft: None,
            clearance_ft: cfg.departure_min_clearance_ft,
            kinds: KB_DEPARTURE,
        },
        // The runway strip: an aircraft on final is necessarily close to the ground, so no
        // clearance is added over terrain or obstacles and the surface is the runway elevation
        // less the allowance. A landing is judged on the point (see [`runway_elev_at`]), not here.
        CK_RUNWAY => CorridorHit {
            surface_ft: Some(c.thr_elev_ft.saturating_sub(cfg.approach_allowance_ft)),
            clearance_ft: 0,
            kinds: KB_RUNWAY,
        },
        _ => {
            // The procedure's own path: the threshold crossing height over the threshold elevation,
            // rising at the published angle, less the allowance, at the centre of the circle (the allowance
            // is the margin for the along-track uncertainty).
            let path = f64::from(c.thr_elev_ft) + f64::from(c.tch_ft) + g.slope * along / FT_M
                - f64::from(cfg.approach_allowance_ft);
            let surface = alt_ceil_ft(path);
            if along + radius_m <= FINAL_ZONE_M {
                // The last 1 NM of the box: no clearance over terrain or obstacles.
                CorridorHit {
                    surface_ft: Some(surface),
                    clearance_ft: 0,
                    kinds: KB_APPROACH,
                }
            } else {
                CorridorHit {
                    surface_ft: Some(surface),
                    clearance_ft: cfg.approach_min_clearance_ft,
                    kinds: KB_APPROACH,
                }
            }
        }
    })
}

/// A track slower than this has no ground track, metres per second.
pub const MIN_TRACK_SPEED_MPS: f64 = 2.0;

/// The ground track of a velocity (east, north metres per second), whole degrees true clockwise
/// from north (0 to 359); -1 where the speed is below [`MIN_TRACK_SPEED_MPS`] or not a number.
// E8: the value is in 0..360 before the cast.
#[allow(clippy::cast_possible_truncation)]
pub fn track_deg_of(ve: f64, vn: f64) -> i16 {
    let speed = oa_math::hypot(ve, vn);
    if !(speed.is_finite() && speed >= MIN_TRACK_SPEED_MPS) {
        return -1;
    }
    let d = oa_math::atan2(ve, vn) / RAD_PER_DEG;
    let r = oa_ieee::round(d);
    let r = if r < 0.0 { r + 360.0 } else { r };
    let r = if r >= 360.0 { r - 360.0 } else { r };
    oa_math::clamp_f64(r, 0.0, 359.0) as i16
}

/// The smallest angle between two bearings, degrees (0 to 180).
pub fn bearing_gap_deg(a: f64, b: f64) -> f64 {
    let d = a - b;
    let d = d - 360.0 * oa_ieee::floor(d / 360.0 + 0.5);
    if d < 0.0 {
        -d
    } else {
        d
    }
}

/// True if a track with ground track `track_deg` is aligned with corridor `c`: an approach corridor
/// with its inbound course (the way out reversed) within `tol_deg`, a runway strip with either
/// direction of the runway within it. A departure corridor holds any track; a track with no ground
/// track (-1) is aligned with no approach corridor or runway strip.
pub fn aligned(c: &Corridor, track_deg: i16, tol_deg: f64) -> bool {
    if c.kind == CK_DEPARTURE {
        return true;
    }
    if track_deg < 0 {
        return false;
    }
    let t = f64::from(track_deg);
    let inbound = bearing_gap_deg(t, c.out_bearing_deg + 180.0);
    if c.kind == CK_APPROACH {
        return inbound <= tol_deg;
    }
    inbound <= tol_deg || bearing_gap_deg(t, c.out_bearing_deg) <= tol_deg
}

/// [`corridor_hit_ft`] for a track with ground track `track_deg`: nothing where the track is not
/// aligned with the corridor ([`aligned`]).
pub fn corridor_hit_for(
    c: &Corridor,
    lat_e7: i32,
    lon_e7: i32,
    radius_m: f64,
    track_deg: i16,
    cfg: &MsawConfig,
) -> Option<CorridorHit> {
    if !aligned(c, track_deg, cfg.capture_heading_deg) {
        return None;
    }
    corridor_hit_ft(c, lat_e7, lon_e7, radius_m, cfg)
}

/// [`corridor_hit_for`] with the corridor's [`CorridorGeom`] given.
pub fn corridor_hit_for_geom(
    c: &Corridor,
    g: &CorridorGeom,
    lat_e7: i32,
    lon_e7: i32,
    radius_m: f64,
    track_deg: i16,
    cfg: &MsawConfig,
) -> Option<CorridorHit> {
    if !aligned(c, track_deg, cfg.capture_heading_deg) {
        return None;
    }
    corridor_hit_geom(c, g, lat_e7, lon_e7, radius_m, cfg)
}

/// The last stretch of a capture box before the threshold, metres (1 NM), where the floor takes no
/// clearance over terrain or obstacles.
pub const FINAL_ZONE_M: f64 = 1852.0;
/// Metres per foot.
const FT_M: f64 = 0.3048;

/// The union of two hits: the higher surface and the higher clearance.
pub(crate) fn hit_union(a: Option<CorridorHit>, b: CorridorHit) -> CorridorHit {
    match a {
        None => b,
        Some(a) => CorridorHit {
            surface_ft: match (a.surface_ft, b.surface_ft) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, None) => x,
                (None, y) => y,
            },
            clearance_ft: a.clearance_ft.max(b.clearance_ft),
            kinds: a.kinds | b.kinds,
        },
    }
}

/// What the corridors of `cfg` say of a point: the union of the hits of every corridor that
/// holds the point's whole query circle, `None` if none does. Looks at every corridor; the net
/// uses [`crate::corridor_hit_at`], which looks at those whose cell holds the point and gives the
/// same answer (tested against this).
pub fn corridor_hit_linear(cfg: &MsawConfig, p: &SamplePoint) -> Option<CorridorHit> {
    let mut best: Option<CorridorHit> = None;
    for c in cfg.corridors.iter() {
        if let Some(h) = corridor_hit_for(
            c,
            p.lat_e7,
            p.lon_e7,
            f64::from(p.radius_m),
            p.track_deg,
            cfg,
        ) {
            best = Some(hit_union(best, h));
        }
    }
    best
}

/// The time of the sample point `k` of `n` over `look_ahead_s`, seconds.
pub fn sample_time_s(k: usize, n: usize, look_ahead_s: f64) -> f64 {
    let steps = n.saturating_sub(1);
    if steps == 0 {
        return 0.0;
    }
    look_ahead_s * (k as f64) / (steps as f64)
}

/// The time span the point `k` stands for: half a step either side of its time, held to the
/// look-ahead. The point's floor is judged against the lowest altitude of the span.
pub fn sample_span_s(k: usize, n: usize, look_ahead_s: f64) -> (f64, f64) {
    let steps = n.saturating_sub(1);
    if steps == 0 {
        return (0.0, look_ahead_s);
    }
    let half = look_ahead_s / (steps as f64) / 2.0;
    let t = sample_time_s(k, n, look_ahead_s);
    (
        oa_math::max_f64(0.0, t - half),
        oa_math::min_f64(look_ahead_s, t + half),
    )
}

/// The sample points of a straight-line path: `out` is filled with `cfg.samples` points (fewer
/// if `out` is shorter) and the count is returned. `None` if the row cannot be projected (a
/// position beyond the latitude of a flat scale, a velocity that is not finite). The radius of a
/// point is the 95 % radius plus the velocity uncertainty times the prediction time of the point,
/// plus half the distance to the next point.
pub fn sample_points(t: &PathStart, cfg: &MsawConfig, out: &mut [SamplePoint]) -> Option<usize> {
    if !(t.lat_deg.is_finite()
        && t.lon_deg.is_finite()
        && t.lat_deg.abs() <= MAX_ABS_LAT_DEG
        && t.lon_deg.abs() <= 180.0
        && t.ve.is_finite()
        && t.vn.is_finite())
    {
        return None;
    }
    let n = cfg.samples.min(out.len());
    let cos_lat = oa_math::cos(t.lat_deg * RAD_PER_DEG);
    if cos_lat.is_nan() || cos_lat <= 0.0 {
        return None;
    }
    let speed = oa_math::hypot(t.ve, t.vn);
    let track_deg = track_deg_of(t.ve, t.vn);
    let step_s = if cfg.samples > 1 {
        cfg.look_ahead_s / ((cfg.samples - 1) as f64)
    } else {
        0.0
    };
    for (k, slot) in out.iter_mut().take(n).enumerate() {
        let ts = sample_time_s(k, cfg.samples, cfg.look_ahead_s);
        let radius = oa_math::min_f64(
            t.r95_m + cfg.velocity_uncertainty_mps * ts + speed * step_s / 2.0,
            MAX_RADIUS_M,
        );
        let lat = t.lat_deg + t.vn * ts / M_PER_DEG;
        // A path that crosses 180 degrees goes on from the other side of the line, so the
        // terrain and obstacles of the far side are looked up, not those on the line.
        let lon = wrap_lon_deg(t.lon_deg + t.ve * ts / (M_PER_DEG * cos_lat));
        *slot = SamplePoint {
            lat_e7: deg_to_e7(lat),
            lon_e7: deg_to_e7(lon),
            radius_m: radius as f32,
            track_deg,
        };
    }
    Some(n)
}

/// A track's start of path in the units the arithmetic uses (the cycle fills it from the row;
/// public so that a test can project a path).
// A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathStart {
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// East and north velocity, metres per second.
    pub ve: f64,
    pub vn: f64,
    /// The 95 % radius already held to the cap, metres.
    pub r95_m: f64,
}

/// The time at which a straight-line altitude first falls below `floor_ft` within
/// `[lo_s, hi_s]`, given that its lowest value there is below it: `lo_s` if it is already below
/// at `lo_s`, else the crossing, held to the span. Always inside the span.
pub fn violation_time_s(alt_ft: f64, vrate_fpm: f64, floor_ft: i32, lo_s: f64, hi_s: f64) -> f64 {
    let at_lo = predicted_alt_ft(alt_ft, vrate_fpm, lo_s);
    let f = f64::from(floor_ft);
    if at_lo < f || vrate_fpm >= 0.0 {
        return lo_s;
    }
    let fps = -vrate_fpm / 60.0;
    // A rate that rounds to nothing has no crossing to find: the earliest time, the urgent
    // side (the proof found the division 0/0 for a denormal rate).
    if fps.is_nan() || fps <= 1.0e-9 {
        return lo_s;
    }
    let t = lo_s + (at_lo - f) / fps;
    oa_math::clamp_f64(t, lo_s, hi_s)
}

/// The grade of a violation `ttv_s` seconds ahead: a warning within `warning_s`, else a caution.
pub fn grade_of(ttv_s: f64, warning_s: f64) -> Grade {
    if ttv_s <= warning_s {
        Grade::Warning
    } else {
        Grade::Caution
    }
}

/// The largest clearance or floor magnitude the configuration may state is in `i32` range with
/// room for the sum with a terrain elevation.
const _: () = assert!(MAX_CLEARANCE_FT < 1_000_000);
const _: () = assert!(MAX_FLOOR_FT == 1_000_000 + MAX_CLEARANCE_FT);
const _: () = assert!(MAX_ABS_ALT_FT < 1.0e9);

#[cfg(kani)]
mod proofs {
    //! Kani proof harnesses (docs/VERIFICATION.md). Compiled only under `cargo kani`.
    use super::*;
    use crate::types::{MAX_ABS_VRATE_FPM, MAX_LOOK_AHEAD_S};
    use alloc::boxed::Box;

    fn cfg_with(tc: i32, oc: i32, amc: i32) -> MsawConfig {
        MsawConfig {
            max_tracks: 1,
            max_open: 1,
            track_budget: 1,
            look_ahead_s: 60.0,
            warning_s: 30.0,
            samples: 2,
            hysteresis_ns: 1,
            terrain_clearance_ft: tc,
            obstacle_clearance_ft: oc,
            max_speed_mps: 300.0,
            wide_degrade_share: 0.5,
            approach_allowance_ft: 0,
            approach_min_clearance_ft: amc,
            departure_min_clearance_ft: amc,
            velocity_uncertainty_mps: 0.0,
            max_altitude_age_s: 12.0,
            stale_hold_s: 30.0,
            altitude_loss_degrade_share: 0.5,
            terminal_lookahead_s: 15.0,
            capture_heading_deg: 30.0,
            corridors: Box::default(),
        }
    }

    // REQ: OA-MSAW-020
    #[kani::proof]
    fn predicted_altitude_is_finite_inside_the_look_ahead_for_bounded_inputs() {
        let (alt, vr, t): (f64, f64, f64) = (kani::any(), kani::any(), kani::any());
        kani::assume(alt.is_finite() && alt >= -MAX_ABS_ALT_FT && alt <= MAX_ABS_ALT_FT);
        kani::assume(vr.is_finite() && vr >= -MAX_ABS_VRATE_FPM && vr <= MAX_ABS_VRATE_FPM);
        kani::assume(t >= 0.0 && t <= MAX_LOOK_AHEAD_S);
        assert!(predicted_alt_ft(alt, vr, t).is_finite());
        kani::cover!(
            true,
            "predicted_altitude_is_finite_inside_the_look_ahead_for_bounded_inputs reaches its end"
        );
    }

    // REQ: OA-MSAW-021
    #[kani::proof]
    fn a_higher_floor_never_removes_an_alert() {
        let (alt, t1, t2, o1, o2, m1, m2): (i32, i32, i32, i32, i32, i32, i32) = (
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        );
        let (tc, oc, amc): (i32, i32, i32) = (kani::any(), kani::any(), kani::any());
        kani::assume(tc >= 0 && tc <= MAX_CLEARANCE_FT);
        kani::assume(oc >= 0 && oc <= MAX_CLEARANCE_FT);
        kani::assume(amc >= 0 && amc <= MAX_CLEARANCE_FT);
        // The same corridor surface (or none) at both points: the corridor and the normal floor
        // are both covered, the surface is a value the geometry gives and is held fixed.
        let a: i32 = kani::any();
        let use_surface: bool = kani::any();
        let in_corridor: bool = kani::any();
        let hit = if in_corridor {
            Some(CorridorHit {
                surface_ft: if use_surface { Some(a) } else { None },
                clearance_ft: amc,
                kinds: 0,
            })
        } else {
            None
        };
        // The second sample is at least as high in every input, none without coverage.
        kani::assume(t1 != FLOOR_NONE && m1 != FLOOR_NONE);
        kani::assume(t1 <= t2 && m1 <= m2);
        kani::assume(o1 == FLOOR_NONE || (o2 != FLOOR_NONE && o1 <= o2));
        // The same area clearance (or none) at both points, the chart altitude not a floor.
        let g: i32 = kani::any();
        kani::assume(g == FLOOR_NONE || (g >= 0 && g <= MAX_CLEARANCE_FT));
        let cfg = cfg_with(tc, oc, amc);
        let s1 = FloorSample {
            terrain_ft: t1,
            obstacle_ft: o1,
            obstacle_covered: true,
            mva_ft: m1,
            gtm_clearance_ft: g,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        };
        let s2 = FloorSample {
            terrain_ft: t2,
            obstacle_ft: o2,
            obstacle_covered: true,
            mva_ft: m2,
            gtm_clearance_ft: g,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        };
        if let (Some((f1, _)), Some((f2, _))) = (floor_of(&s1, hit, &cfg), floor_of(&s2, hit, &cfg))
        {
            assert!(f1 <= f2);
            if violates(alt, f1) {
                assert!(violates(alt, f2));
            }
        } else {
            assert!(false);
        }
        kani::cover!(
            true,
            "a_higher_floor_never_removes_an_alert reaches its end"
        );
    }

    // The domain proved: any finite altitude within MAX_ABS_ALT_FT, any finite vertical rate
    // within MAX_ABS_VRATE_FPM, any span inside [0, MAX_LOOK_AHEAD_S], and any floor the net can
    // compute, which is MAX_FLOOR_FT in magnitude (terrain held to a million feet plus the largest
    // clearance).
    // REQ: OA-MSAW-022
    #[kani::proof]
    fn a_violation_time_stays_inside_its_span_for_bounded_inputs() {
        let (alt, vr, lo, hi): (f64, f64, f64, f64) =
            (kani::any(), kani::any(), kani::any(), kani::any());
        let floor: i32 = kani::any();
        kani::assume(alt.is_finite() && alt >= -MAX_ABS_ALT_FT && alt <= MAX_ABS_ALT_FT);
        kani::assume(vr.is_finite() && vr >= -MAX_ABS_VRATE_FPM && vr <= MAX_ABS_VRATE_FPM);
        kani::assume(lo >= 0.0 && lo <= hi && hi <= MAX_LOOK_AHEAD_S);
        kani::assume(floor >= -MAX_FLOOR_FT && floor <= MAX_FLOOR_FT);
        let t = violation_time_s(alt, vr, floor, lo, hi);
        assert!(t >= lo && t <= hi);
        kani::cover!(
            true,
            "a_violation_time_stays_inside_its_span_for_bounded_inputs reaches its end"
        );
    }

    // REQ: OA-MSAW-043
    #[kani::proof]
    fn the_corridor_floor_is_never_below_terrain_or_obstacles_plus_the_approach_clearance() {
        let (t, o, m, a, amc): (i32, i32, i32, i32, i32) = (
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        );
        let covered: bool = kani::any();
        kani::assume(amc >= 0 && amc <= MAX_CLEARANCE_FT);
        let cfg = cfg_with(0, 0, amc);
        let s = FloorSample {
            terrain_ft: t,
            obstacle_ft: o,
            obstacle_covered: covered,
            mva_ft: m,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        };
        let hit = CorridorHit {
            surface_ft: Some(a),
            clearance_ft: amc,
            kinds: 0,
        };
        if let Some((f, _)) = floor_of(&s, Some(hit), &cfg) {
            // An answer needs terrain and the obstacle data, and then it holds the floor above
            // both (the chart altitude is not a condition inside a corridor).
            assert!(t != FLOOR_NONE && covered);
            assert!(f >= t.saturating_add(amc));
            assert!(f >= a);
            if o != FLOOR_NONE {
                assert!(f >= o.saturating_add(amc));
            }
        } else {
            assert!(t == FLOOR_NONE || !covered);
        }
        kani::cover!(true, "the_corridor_floor_is_never_below_terrain_or_obstacles_plus_the_approach_clearance reaches its end");
    }

    // REQ: OA-MSAW-059
    #[kani::proof]
    fn the_airport_area_floor_is_never_below_terrain_or_obstacles_plus_the_area_clearance() {
        let (t, o, ac, ak, low, tc): (i32, i32, i32, i32, i32, i32) = (
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        );
        kani::assume(ac >= 0 && ac <= MAX_CLEARANCE_FT);
        kani::assume(tc >= 0 && tc <= MAX_CLEARANCE_FT);
        // Inside the area (below its ceiling) with no explicit gtm_clearance.
        kani::assume(ak != FLOOR_NONE && low < ak);
        let s = FloorSample {
            terrain_ft: t,
            obstacle_ft: o,
            obstacle_covered: true,
            mva_ft: FLOOR_NONE,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft: ac,
            apt_ceiling_ft: ak,
        };
        let cfg = cfg_with(tc, 0, 0);
        if let Some((f, _)) = floor_of(&with_airport_area(&s, low), None, &cfg) {
            // The floor is an area object, never an inhibit: it holds terrain plus the area's
            // clearance and the obstacle top plus the same clearance.
            assert!(f >= t.saturating_add(ac));
            if o != FLOOR_NONE {
                assert!(f >= o.saturating_add(ac));
            }
        } else {
            assert!(t == FLOOR_NONE);
        }
        kani::cover!(true, "the_airport_area_floor_is_never_below_terrain_or_obstacles_plus_the_area_clearance reaches its end");
    }

    // REQ: OA-MSAW-093
    #[kani::proof]
    fn a_longitude_difference_is_the_short_way_round_and_never_over_half_a_turn() {
        let (to, from): (i32, i32) = (kani::any(), kani::any());
        let d = lon_diff_e7(to, from);
        let plain = f64::from(to) - f64::from(from);
        assert!(d.abs() <= 1.8e9);
        // The plain difference, or the plain one a whole turn (3.6e9 in 1e-7 degree) away.
        assert!(d == plain || d == plain - 3.6e9 || d == plain + 3.6e9);
        // Inside half a turn the difference is the plain one.
        if plain.abs() <= 1.8e9 {
            assert!(d == plain);
        }
        kani::cover!(true, "a_longitude_difference_is_the_short_way_round_and_never_over_half_a_turn reaches its end");
    }

    // The plan-level property (a row past the hold is never planned) did not finish in 10 minutes
    // under Kani (msaw_plan with its allocation); it is a test (OA-MSAW-065). What is proved is the
    // classification msaw_plan switches on.
    // REQ: OA-MSAW-065
    #[kani::proof]
    fn an_altitude_older_than_the_hold_is_classed_lost_and_an_extrapolation_never_climbs() {
        let (age, max, hold): (f32, f64, f64) = (kani::any(), kani::any(), kani::any());
        kani::assume(max.is_finite() && max > 0.0 && hold.is_finite() && hold >= max);
        let u = altitude_use(age, max, hold);
        if !age.is_nan() && f64::from(age) > hold {
            assert!(u == AltUse::Lost);
        }
        if age.is_nan() || f64::from(age) <= max {
            assert!(u == AltUse::Fresh);
        }
        // A descent is carried on, a climb never: the extrapolated altitude is not above the altitude.
        let (alt, vr, a): (f64, f64, f64) = (kani::any(), kani::any(), kani::any());
        kani::assume(alt.is_finite() && alt >= -MAX_ABS_ALT_FT && alt <= MAX_ABS_ALT_FT);
        kani::assume(vr.is_nan() || (vr.is_finite() && vr.abs() <= MAX_ABS_VRATE_FPM));
        kani::assume(a.is_finite() && a >= 0.0 && a <= MAX_LOOK_AHEAD_S);
        assert!(extrapolated_alt_ft(alt, vr, a) <= alt);
        kani::cover!(true, "an_altitude_older_than_the_hold_is_classed_lost_and_an_extrapolation_never_climbs reaches its end");
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]
pub(crate) mod geom_tests {
    use super::*;
    use alloc::boxed::Box;

    /// The old `corridor_hit_ft`: every trig value and root taken on each call.
    fn corridor_hit_ft_old(
        c: &Corridor,
        lat_e7: i32,
        lon_e7: i32,
        radius_m: f64,
        cfg: &MsawConfig,
    ) -> Option<CorridorHit> {
        let thr_lat = f64::from(c.thr_lat_e7) * 1.0e-7;
        let cos_lat = oa_math::cos(thr_lat * RAD_PER_DEG);
        let (sin_b, cos_b) = oa_math::sin_cos(c.out_bearing_deg * RAD_PER_DEG);
        let dy = f64::from(lat_e7.saturating_sub(c.thr_lat_e7)) * 1.0e-7 * M_PER_DEG;
        let dx = lon_diff_e7(lon_e7, c.thr_lon_e7) * 1.0e-7 * M_PER_DEG * cos_lat;
        let along = dx * sin_b + dy * cos_b;
        let across = dx * cos_b - dy * sin_b;
        let cross = if across < 0.0 { -across } else { across };
        if !(along.is_finite() && cross.is_finite() && radius_m >= 0.0) {
            return None;
        }
        if along < radius_m || c.length_m - along < radius_m {
            return None;
        }
        let k = (c.far_half_width_m - c.near_half_width_m) / c.length_m;
        let half = c.near_half_width_m + k * along;
        let side = (half - cross) / oa_ieee::sqrt(1.0 + k * k);
        if side.is_nan() || side < radius_m {
            return None;
        }
        Some(match c.kind {
            CK_DEPARTURE => CorridorHit {
                surface_ft: None,
                clearance_ft: cfg.departure_min_clearance_ft,
                kinds: KB_DEPARTURE,
            },
            // The runway strip: an aircraft on final is necessarily close to the ground, so no
            // clearance is added over terrain or obstacles and the surface is the runway elevation
            // less the allowance. A landing is judged on the point (see [`runway_elev_at`]), not here.
            CK_RUNWAY => CorridorHit {
                surface_ft: Some(c.thr_elev_ft.saturating_sub(cfg.approach_allowance_ft)),
                clearance_ft: 0,
                kinds: KB_RUNWAY,
            },
            _ => {
                // The procedure's own path: the threshold crossing height over the threshold elevation,
                // rising at the published angle, less the allowance, at the centre of the circle (the allowance
                // is the margin for the along-track uncertainty).
                let slope = oa_math::tan(c.path_angle_deg * RAD_PER_DEG);
                let path = f64::from(c.thr_elev_ft) + f64::from(c.tch_ft) + slope * along / FT_M
                    - f64::from(cfg.approach_allowance_ft);
                let surface = alt_ceil_ft(path);
                if along + radius_m <= FINAL_ZONE_M {
                    // The last 1 NM of the box: no clearance over terrain or obstacles.
                    CorridorHit {
                        surface_ft: Some(surface),
                        clearance_ft: 0,
                        kinds: KB_APPROACH,
                    }
                } else {
                    CorridorHit {
                        surface_ft: Some(surface),
                        clearance_ft: cfg.approach_min_clearance_ft,
                        kinds: KB_APPROACH,
                    }
                }
            }
        })
    }

    pub(crate) struct Rng(pub u64);
    impl Rng {
        pub(crate) fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        pub(crate) fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }
        pub(crate) fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.unit()
        }
        pub(crate) fn pick(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    pub(crate) fn config() -> MsawConfig {
        MsawConfig {
            max_tracks: 1,
            max_open: 1,
            track_budget: 1,
            look_ahead_s: 60.0,
            warning_s: 30.0,
            samples: 2,
            hysteresis_ns: 1,
            terrain_clearance_ft: 500,
            obstacle_clearance_ft: 500,
            max_speed_mps: 300.0,
            wide_degrade_share: 0.5,
            approach_allowance_ft: 100,
            approach_min_clearance_ft: 100,
            departure_min_clearance_ft: 100,
            velocity_uncertainty_mps: 0.0,
            max_altitude_age_s: 12.0,
            stale_hold_s: 30.0,
            altitude_loss_degrade_share: 0.5,
            terminal_lookahead_s: 15.0,
            capture_heading_deg: 30.0,
            corridors: Box::default(),
        }
    }

    /// A corridor with plain values most of the time and odd ones (zero length, negative widths,
    /// a path angle of any size) now and then.
    pub(crate) fn random_corridor(r: &mut Rng) -> Corridor {
        let odd = r.pick(8) == 0;
        Corridor {
            kind: r.pick(3) as u8,
            thr_lat_e7: (r.range(-84.0, 84.0) * 1.0e7) as i32,
            thr_lon_e7: (r.range(-179.0, 179.0) * 1.0e7) as i32,
            out_bearing_deg: if odd {
                r.range(-720.0, 720.0)
            } else {
                r.range(0.0, 360.0)
            },
            length_m: if odd {
                r.range(-5.0, 100.0)
            } else {
                r.range(500.0, 40_000.0)
            },
            near_half_width_m: if odd {
                r.range(-50.0, 50.0)
            } else {
                r.range(20.0, 600.0)
            },
            far_half_width_m: if odd {
                r.range(-50.0, 5_000.0)
            } else {
                r.range(100.0, 4_000.0)
            },
            thr_elev_ft: r.pick(9_000) as i32 - 200,
            faf_alt_ft: r.pick(9_000) as i32,
            land_from_m: r.range(0.0, 500.0),
            pave_half_m: r.range(0.0, 60.0),
            far_elev_ft: r.pick(9_000) as i32,
            path_angle_deg: if odd {
                r.range(-95.0, 95.0)
            } else {
                r.range(2.0, 6.0)
            },
            tch_ft: r.pick(100) as i32,
        }
    }

    // REQ: OA-MSAW-054
    #[test]
    fn the_corridor_hit_from_stored_values_is_bit_identical_to_the_old_one() {
        let mut r = Rng(0xC0DE_0054);
        let mut cfg = config();
        let (mut some, mut none) = (0u32, 0u32);
        for _ in 0..4_000 {
            let c = random_corridor(&mut r);
            let g = CorridorGeom::of(&c);
            // Points in, near and far from the corridor, with circles of every size.
            for _ in 0..6 {
                let along = r.range(-2_000.0, c.length_m.max(1.0) + 2_000.0);
                let across = r.range(-1.5, 1.5) * c.far_half_width_m.abs().max(30.0);
                let b = c.out_bearing_deg.to_radians();
                let cos = (f64::from(c.thr_lat_e7) * 1.0e-7).to_radians().cos();
                let (sb, cb) = b.sin_cos();
                let (dx, dy) = (along * sb + across * cb, along * cb - across * sb);
                let la = c.thr_lat_e7.saturating_add((dy / M_PER_DEG * 1.0e7) as i32);
                let lo = c
                    .thr_lon_e7
                    .saturating_add((dx / (M_PER_DEG * cos) * 1.0e7) as i32);
                let rad = [0.0, 1.0, 50.0, 400.0, 3_000.0, -1.0, f64::NAN][r.pick(7) as usize];
                cfg.capture_heading_deg = [10.0, 30.0, 180.0][r.pick(3) as usize];
                cfg.approach_allowance_ft = r.pick(300) as i32;
                let track = r.pick(361) as i16 - 1;
                let old = corridor_hit_ft_old(&c, la, lo, rad, &cfg);
                assert_eq!(corridor_hit_geom(&c, &g, la, lo, rad, &cfg), old);
                assert_eq!(corridor_hit_ft(&c, la, lo, rad, &cfg), old);
                let old_for = if aligned(&c, track, cfg.capture_heading_deg) {
                    old
                } else {
                    None
                };
                assert_eq!(
                    corridor_hit_for_geom(&c, &g, la, lo, rad, track, &cfg),
                    old_for
                );
                assert_eq!(corridor_hit_for(&c, la, lo, rad, track, &cfg), old_for);
                if old.is_some() {
                    some += 1
                } else {
                    none += 1
                }
            }
        }
        // Both answers were common, so the comparison was not of nothing with nothing.
        assert!(some > 1_000 && none > 1_000, "{some} {none}");
    }

    /// `cargo test --release -p oa-msaw hit_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn hit_timing() {
        let mut r = Rng(78);
        let cfg = config();
        let cs: Vec<Corridor> = (0..64).map(|_| random_corridor(&mut r)).collect();
        let gs: Vec<CorridorGeom> = cs.iter().map(CorridorGeom::of).collect();
        let q: Vec<(usize, i32, i32)> = (0..20_000)
            .map(|_| {
                let k = r.pick(64) as usize;
                (
                    k,
                    cs[k]
                        .thr_lat_e7
                        .saturating_add(r.pick(400_000) as i32 - 200_000),
                    cs[k]
                        .thr_lon_e7
                        .saturating_add(r.pick(400_000) as i32 - 200_000),
                )
            })
            .collect();
        let (mut old_ns, mut new_ns, mut n) = (u128::MAX, u128::MAX, 0usize);
        for _ in 0..25 {
            let t = std::time::Instant::now();
            for &(k, la, lo) in &q {
                n += usize::from(corridor_hit_ft_old(&cs[k], la, lo, 300.0, &cfg).is_some());
            }
            old_ns = old_ns.min(t.elapsed().as_nanos());
            let t = std::time::Instant::now();
            for &(k, la, lo) in &q {
                n += usize::from(corridor_hit_geom(&cs[k], &gs[k], la, lo, 300.0, &cfg).is_some());
            }
            new_ns = new_ns.min(t.elapsed().as_nanos());
        }
        std::println!(
            "corridor_hit: old {} ns/call, new {} ns/call ({n})",
            old_ns / q.len() as u128,
            new_ns / q.len() as u128
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod coverage_tests {
    use super::*;
    use crate::calc::geom_tests::config;

    fn runway(land_from_m: f64) -> Corridor {
        Corridor {
            kind: CK_RUNWAY,
            thr_lat_e7: 0,
            thr_lon_e7: 0,
            out_bearing_deg: 90.0,
            length_m: 3_000.0,
            near_half_width_m: 100.0,
            far_half_width_m: 100.0,
            thr_elev_ft: 500,
            faf_alt_ft: 0,
            land_from_m,
            pave_half_m: 30.0,
            far_elev_ft: 500,
            path_angle_deg: 0.0,
            tch_ft: 0,
        }
    }

    fn sample(gtm: i32, apt: i32, ceiling: i32) -> FloorSample {
        FloorSample {
            terrain_ft: 1_000,
            obstacle_ft: 900,
            obstacle_covered: true,
            mva_ft: 2_000,
            gtm_clearance_ft: gtm,
            apt_clearance_ft: apt,
            apt_ceiling_ft: ceiling,
        }
    }

    // Derivation: the airport area's clearance replaces the general one only below a ceiling, so an
    // area with a clearance and no ceiling changes nothing, and one with both below its ceiling
    // gives its clearance and drops the ceiling (the mark that it was applied).
    // REQ: OA-MSAW-054
    #[test]
    fn an_airport_area_without_a_ceiling_leaves_the_sample_as_it_was() {
        let none = sample(FLOOR_NONE, 300, FLOOR_NONE);
        assert_eq!(with_airport_area(&none, -1_000), none);
        let both = sample(FLOOR_NONE, 300, 5_000);
        assert_eq!(
            with_airport_area(&both, 4_999),
            sample(300, 300, FLOOR_NONE)
        );
        assert_eq!(with_airport_area(&both, 5_000), both);
    }

    // Derivation: a circle wholly over the pavement, either side of the centreline, has the runway
    // elevation (500 ft at both ends, so 500 at every point); a circle with a radius that is not a
    // number or is negative, a bearing that is not a number, or a strip with no runway length
    // (the runway begins at its far end) has none.
    // REQ: OA-MSAW-054
    #[test]
    fn a_runway_elevation_is_given_for_a_circle_on_either_side_and_refused_for_bad_values() {
        let c = runway(100.0);
        // 0.01 degree of longitude along the equator is 1,112 m along the centreline; 1e-5 degree of
        // latitude is 1.1 m to its left (north of an eastward runway) or right.
        for lat_e7 in [100, -100, 0] {
            assert_eq!(
                runway_elev_at(&c, lat_e7, 100_000, 5.0),
                Some(500),
                "{lat_e7}"
            );
        }
        assert_eq!(runway_elev_at(&c, 0, 100_000, f64::NAN), None);
        assert_eq!(runway_elev_at(&c, 0, 100_000, -1.0), None);
        assert_eq!(runway_elev_at(&c, 0, 100_000, 0.0), Some(500));
        assert_eq!(runway_elev_at(&runway(3_000.0), 0, 100_000, 5.0), None);
        assert_eq!(runway_elev_at(&runway(3_001.0), 0, 100_000, 5.0), None);
        let mut bad = runway(100.0);
        bad.out_bearing_deg = f64::NAN;
        assert_eq!(runway_elev_at(&bad, 0, 100_000, 5.0), None);
    }

    // Derivation: a corridor whose bearing is not a number has no along-track distance, so it holds
    // nothing; one of no length that is asked about its own threshold with a radius of zero has a
    // widening of 0 / 0, so its half-width is not a number and it holds nothing, while the same
    // query at a length of 100 m holds the point, with the departure clearance and no surface.
    // REQ: OA-MSAW-054
    #[test]
    fn a_corridor_with_a_bearing_or_a_length_that_gives_no_number_holds_nothing() {
        let cfg = config();
        let mut c = runway(0.0);
        c.kind = CK_DEPARTURE;
        c.length_m = 100.0;
        assert_eq!(
            corridor_hit_ft(&c, 0, 0, 0.0, &cfg),
            Some(CorridorHit {
                surface_ft: None,
                clearance_ft: cfg.departure_min_clearance_ft,
                kinds: KB_DEPARTURE,
            })
        );
        c.length_m = 0.0;
        assert_eq!(corridor_hit_ft(&c, 0, 0, 0.0, &cfg), None);
        c.length_m = 100.0;
        c.out_bearing_deg = f64::NAN;
        assert_eq!(corridor_hit_ft(&c, 0, 0, 0.0, &cfg), None);
    }

    // Derivation: a speed that is not a number, infinite or under 2 m/s has no track (-1); due
    // north is 0, east 90, west 270.
    // REQ: OA-MSAW-054
    #[test]
    fn a_track_needs_a_finite_speed_of_at_least_two_metres_per_second() {
        assert_eq!(track_deg_of(f64::NAN, 0.0), -1);
        assert_eq!(track_deg_of(f64::INFINITY, 0.0), -1);
        assert_eq!(track_deg_of(1.0, 1.0), -1);
        assert_eq!(track_deg_of(0.0, 5.0), 0);
        assert_eq!(track_deg_of(5.0, 0.0), 90);
        assert_eq!(track_deg_of(-5.0, 0.0), 270);
    }

    // Derivation: a surface that is not a number is held at the highest value (conservative when
    // high); a surface above the hold is held to it.
    // REQ: OA-MSAW-054
    #[test]
    fn a_surface_that_is_not_a_number_is_held_at_the_highest_value() {
        assert_eq!(alt_ceil_ft(f64::NAN), i32::MAX);
        assert_eq!(alt_ceil_ft(2.5), 3);
        assert_eq!(alt_ceil_ft(2.0e9), 1_000_000_000);
    }

    // Derivation: a path of one point has no step: its time is 0 and its span is the whole
    // look-ahead (no points at all give the same).
    // REQ: OA-MSAW-054
    #[test]
    fn a_path_of_one_point_stands_for_the_whole_look_ahead() {
        assert_eq!(sample_time_s(0, 1, 60.0), 0.0);
        assert_eq!(sample_time_s(0, 0, 60.0), 0.0);
        assert_eq!(sample_span_s(0, 1, 60.0), (0.0, 60.0));
        assert_eq!(sample_span_s(0, 0, 60.0), (0.0, 60.0));
        assert_eq!(sample_span_s(1, 3, 60.0), (15.0, 45.0));
    }

    // Derivation: a start with a latitude, a longitude or a north velocity that is not a number, or a
    // longitude past 180 degrees, cannot be projected; a start at rest at 10 N 20 E with a radius of
    // 100 m and one sample is one point of that position and radius with no track.
    // REQ: OA-MSAW-054
    #[test]
    fn a_path_start_that_cannot_be_projected_gives_no_points_and_one_sample_gives_one() {
        let start = PathStart {
            lat_deg: 10.0,
            lon_deg: 20.0,
            ve: 0.0,
            vn: 0.0,
            r95_m: 100.0,
        };
        let blank = SamplePoint {
            lat_e7: 0,
            lon_e7: 0,
            radius_m: 0.0,
            track_deg: 0,
        };
        let mut out = [blank; 2];
        let cfg = config();
        for bad in [
            PathStart {
                lat_deg: f64::NAN,
                ..start
            },
            PathStart {
                lon_deg: f64::NAN,
                ..start
            },
            PathStart {
                lon_deg: 180.5,
                ..start
            },
            PathStart {
                vn: f64::NAN,
                ..start
            },
        ] {
            assert_eq!(sample_points(&bad, &cfg, &mut out), None);
        }
        let mut one = config();
        one.samples = 1;
        assert_eq!(sample_points(&start, &one, &mut out), Some(1));
        assert_eq!(
            out[0],
            SamplePoint {
                lat_e7: 100_000_000,
                lon_e7: 200_000_000,
                radius_m: 100.0,
                track_deg: -1,
            }
        );
    }

    // Derivation: a rate of zero or above never falls, so the violation is at the start of the span
    // even when the altitude there is above the floor; a rate so small it rounds to nothing
    // (1e-12 ft/min) has no crossing and the time is the start.
    // REQ: OA-MSAW-054
    #[test]
    fn a_violation_time_is_the_start_of_the_span_for_a_rate_that_cannot_fall() {
        assert_eq!(violation_time_s(1_000.0, 0.0, 500, 2.0, 5.0), 2.0);
        assert_eq!(violation_time_s(1_000.0, 100.0, 500, 2.0, 5.0), 2.0);
        assert_eq!(violation_time_s(1_000.0, -1.0e-12, 500, 2.0, 5.0), 2.0);
        assert_eq!(violation_time_s(1_000.0, f64::NAN, 500, 2.0, 5.0), 2.0);
    }
}
