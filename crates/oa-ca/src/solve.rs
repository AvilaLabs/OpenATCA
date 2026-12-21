//! Straight-line relative motion: the loss intervals and the miss distances. Core (pure).
//!
//! Two aircraft at relative position `r` (metres, east and north of the first) with relative
//! velocity `v` (metres per second) are in horizontal loss at time `t` while `|r + v t| < H`.
//! That is a quadratic in `t`, solved by its discriminant `H^2 a - cross(r, v)^2` (`a = v.v`) and
//! the time of closest approach `-(r.v) / a`. The discriminant does cancel near tangency, where the
//! perpendicular miss `|cross| / sqrt(a)` is close to `H`: its rounding error is a few units of
//! `2^-52 H^2 a`, so the half-width of the pass, `sqrt(disc) / a`, is off by at most about
//! `3e-8 H / sqrt(a)` seconds, a distance of about `3e-8 H` (0.03 m at the largest `H`, well inside
//! the 1 m tolerance of the tests), and which side of zero a tiny discriminant falls on decides only
//! a pass of that size: a pair inside now is kept current either way (`step_of`), and the edges are
//! strict in any case.
//! Vertically, relative altitude `dz` (feet) and rate `dvz` (feet per second) are in loss while
//! `|dz + dvz t| < V`, which is linear. A pair is in conflict when the two loss intervals meet
//! inside `[0, T]`, `T` the look-ahead.
//!
//! Stated bounds (the proofs in this file hold for them, and the cycle refuses what exceeds
//! them before it calls here): components of `r` at most [`MAX_COORD_M`], of `v` at most
//! [`MAX_REL_SPEED_MPS`], `H` in `(0, MAX_RADIUS_M]`, `T` in `(0, MAX_LOOK_AHEAD_S]`, `|dz|` and
//! `V` at most [`MAX_ALT_FT`], `|dvz|` at most [`MAX_ABS_VRATE_FPS`]. A relative speed under
//! [`STATIONARY_SPEED_MPS`] (a relative drift of under half a metre in the longest look-ahead, inside the 1 m of the proofs' tolerance) is
//! taken as zero: the pair is inside for the whole look-ahead or never. The same for a relative
//! vertical rate under [`LEVEL_RATE_FPS`]. Every division is by a quantity at least the threshold,
//! so no result is infinite or NaN for inputs within the bounds.
//!
//! Edges are strict, as in `oa-encounter`: a separation equal to the minimum is not inside it.

/// Largest component of the relative position, metres.
pub const MAX_COORD_M: f64 = 1.0e6;
/// Largest component of the relative velocity, metres per second.
pub const MAX_REL_SPEED_MPS: f64 = 4.0e3;
/// Largest horizontal separation limit, metres.
pub const MAX_RADIUS_M: f64 = 1.0e6;
/// Longest look-ahead, seconds.
pub const MAX_LOOK_AHEAD_S: f64 = 1.0e4;
/// Largest relative altitude and vertical limit, feet.
pub const MAX_ALT_FT: f64 = 1.0e6;
/// Largest relative vertical rate, feet per second.
pub const MAX_ABS_VRATE_FPS: f64 = 2.0e3;
/// A relative speed under this, metres per second, is taken as zero.
pub const STATIONARY_SPEED_MPS: f64 = 5.0e-5;
/// A relative vertical rate under this, feet per second, is taken as zero.
pub const LEVEL_RATE_FPS: f64 = 5.0e-5;

/// A loss interval inside the look-ahead, seconds from now, `0 <= lo <= hi <= T`.
// A7.2: transient, one per pair evaluation; size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub lo: f64,
    pub hi: f64,
    /// The pair is inside the limit now (`t = 0`, strictly).
    pub now: bool,
}

/// What the horizontal solver has once the discriminant is known: the answer where no square root
/// is needed, or the quantities the root step takes.
// A7.2: transient, one per pair evaluation; size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HorizontalStep {
    /// The span (or none) without a square root.
    Done(Option<Span>),
    /// The pair needs `sqrt(disc)`: `disc > 0`, `a` the squared relative speed (at least the
    /// stationary threshold squared), `tc` the time of closest approach.
    Root {
        now: bool,
        tc: f64,
        a: f64,
        disc: f64,
    },
}

/// The first step of [`horizontal_span`]: everything up to the square root of the discriminant.
/// The values it works from are computed apart (the squared speed, the discriminant, the time of
/// closest approach) and the decision on them is [`step_of`], so that the arithmetic is proved apart and the
/// decision, which is a few comparisons, is tested over random inputs (`tests/split.rs`).
pub fn horizontal_step(rx: f64, ry: f64, vx: f64, vy: f64, h: f64, t_max: f64) -> HorizontalStep {
    let hh = h * h;
    let now = rx * rx + ry * ry < hh;
    let a = vx * vx + vy * vy;
    if a < STATIONARY_SPEED_MPS * STATIONARY_SPEED_MPS {
        // A speed taken as zero: the other two values are not used (and `tc` would divide by it).
        return step_of(now, a, 0.0, 0.0, t_max);
    }
    step_of(
        now,
        a,
        discriminant(rx, ry, vx, vy, hh, a),
        approach_time(rx, ry, vx, vy, a),
        t_max,
    )
}

/// The discriminant `H^2 a - cross(r, v)^2` of the horizontal loss quadratic.
fn discriminant(rx: f64, ry: f64, vx: f64, vy: f64, hh: f64, a: f64) -> f64 {
    let cross = rx * vy - ry * vx;
    hh * a - cross * cross
}

/// The unclamped time of closest approach `-(r.v) / a`.
fn approach_time(rx: f64, ry: f64, vx: f64, vy: f64, a: f64) -> f64 {
    -(rx * vx + ry * vy) / a
}

/// The decision of [`horizontal_step`] from `now`, the squared speed `a`, the discriminant and the
/// time of closest approach `tc` (the proofs of the arithmetic around it take each of the last
/// three under the contract proved for the function that computes it; `step_of` itself is
/// tested, not proved).
pub fn step_of(now: bool, a: f64, disc: f64, tc: f64, t_max: f64) -> HorizontalStep {
    if a < STATIONARY_SPEED_MPS * STATIONARY_SPEED_MPS {
        return HorizontalStep::Done(if now {
            Some(Span {
                lo: 0.0,
                hi: t_max,
                now,
            })
        } else {
            None
        });
    }
    if disc <= 0.0 {
        // Never inside; or inside now by less than the rounding of the discriminant, in which
        // case the pair is kept as current and leaves at the closest approach.
        return HorizontalStep::Done(if now {
            let hi = if tc < 0.0 {
                0.0
            } else if tc > t_max {
                t_max
            } else {
                tc
            };
            Some(Span { lo: 0.0, hi, now })
        } else {
            None
        });
    }
    HorizontalStep::Root { now, tc, a, disc }
}

/// The last step of [`horizontal_span`]: the span from the square root of the discriminant,
/// `root = sqrt(disc)`. It takes `root` as a parameter so that it is proved apart from the square
/// root (the contract it is proved for is in the proofs module).
pub fn span_from_root(now: bool, tc: f64, a: f64, t_max: f64, root: f64) -> Option<Span> {
    let w = root / a;
    let t1 = tc - w;
    let t2 = tc + w;
    let lo = if now || t1 < 0.0 { 0.0 } else { t1 };
    let hi = if t2 > t_max {
        t_max
    } else if now && t2 < 0.0 {
        // Inside now: the pair leaves at `t2 >= 0` in exact arithmetic; a rounded `t2` just
        // below zero (a tiny discriminant) must not turn a current loss into no loss.
        0.0
    } else {
        t2
    };
    if lo > hi {
        None
    } else {
        Some(Span { lo, hi, now })
    }
}

/// The loss interval of the horizontal separation, or `None` if the pair is never inside the
/// limit `h` within `[0, t_max]`. `(rx, ry)` is the relative position, `(vx, vy)` the relative
/// velocity.
pub fn horizontal_span(rx: f64, ry: f64, vx: f64, vy: f64, h: f64, t_max: f64) -> Option<Span> {
    match horizontal_step(rx, ry, vx, vy, h, t_max) {
        HorizontalStep::Done(s) => s,
        HorizontalStep::Root { now, tc, a, disc } => {
            span_from_root(now, tc, a, t_max, oa_ieee::sqrt(disc))
        }
    }
}

/// The loss interval of the vertical separation `|dz + dvz t| < v`, or `None` if never inside
/// within `[0, t_max]`. `dvz` is feet per second.
pub fn vertical_span(dz: f64, dvz: f64, v: f64, t_max: f64) -> Option<Span> {
    let now = dz < v && -dz < v;
    if dvz < LEVEL_RATE_FPS && -dvz < LEVEL_RATE_FPS {
        return if now {
            Some(Span {
                lo: 0.0,
                hi: t_max,
                now,
            })
        } else {
            None
        };
    }
    let ta = (-v - dz) / dvz;
    let tb = (v - dz) / dvz;
    let (t1, t2) = if dvz > 0.0 { (ta, tb) } else { (tb, ta) };
    let lo = if now || t1 < 0.0 { 0.0 } else { t1 };
    let hi = if t2 > t_max {
        t_max
    } else if now && t2 < 0.0 {
        // Inside now: the pair leaves at `t2 >= 0` in exact arithmetic; a rounded `t2` just
        // below zero (a tiny discriminant) must not turn a current loss into no loss.
        0.0
    } else {
        t2
    };
    if lo > hi {
        None
    } else {
        Some(Span { lo, hi, now })
    }
}

/// The vertical loss interval of a pair whose relative rate is only known to lie in
/// `[dvz_lo, dvz_hi]` (feet per second), or `None` if no rate in the range loses separation inside
/// `[0, t_max]`: the union over the range of [`vertical_span`], which is one interval. It starts
/// when the closing rate that is largest would bring the pair inside `v`, and ends when the
/// smallest closing rate that still reaches would leave it (the end of the look-ahead if the
/// range holds a rate that closes arbitrarily slowly, or a level one for a pair inside now).
pub fn bounded_vertical_span(
    dz: f64,
    dvz_lo: f64,
    dvz_hi: f64,
    v: f64,
    t_max: f64,
) -> Option<Span> {
    let now = dz < v && -dz < v;
    let (best, slow) = if dz >= 0.0 {
        (dvz_lo, dvz_hi)
    } else {
        (dvz_hi, dvz_lo)
    };
    let first = vertical_span(dz, best, v, t_max)?;
    // A pair inside now leaves last at the rate nearest to level that the range holds.
    let slow = if now {
        oa_math::clamp_f64(0.0, dvz_lo, dvz_hi)
    } else {
        slow
    };
    let hi = vertical_span(dz, slow, v, t_max).map_or(t_max, |s| s.hi);
    Some(Span {
        lo: first.lo,
        hi: oa_math::max_f64(hi, first.hi),
        now: first.now,
    })
}

/// What is known of a pair whose altitudes are both known and of which at least one vertical rate
/// is not (OA-CA-064): the vertical separation, the range of the relative rate (feet per second),
/// and how far the altitudes may have moved unseen, feet. An unknown rate lies within
/// `[-bound_fpm, bound_fpm]`, a known one is itself; an aircraft of unknown rate may have moved
/// `bound_fpm` times the age of its newest report (tenths of a second) either way since that
/// report, whatever the track's altitude now says. `None` for any other pair.
pub fn rate_bound(
    alt_ft: (f32, f32),
    rate_fpm: (f32, f32),
    age_ds: (u16, u16),
    bound_fpm: (f64, f64),
) -> Option<(f64, (f64, f64), f64)> {
    rate_range_bound(
        alt_ft,
        rate_fpm,
        age_ds,
        ((-bound_fpm.0, bound_fpm.0), (-bound_fpm.1, bound_fpm.1)),
        (0.0, 0.0),
    )
}

/// The least half-width of the interval round a reported vertical rate, feet per minute
/// (OA-CA-065). Ours, not a standard's: above the rate noise of the reports (their rate is read in
/// steps of 64 ft/min) and the changes of rate within the 10 s a report may be old.
pub const RATE_INTERVAL_FLOOR_FPM: f64 = 1_000.0;

/// The half-width of the interval round a reported vertical rate, as a fraction of the rate
/// (OA-CA-065). Ours: where the two terms meet is 4,000 ft/min.
pub const RATE_INTERVAL_FRACTION: f64 = 0.25;

/// The step of [`CaTrack::report_rate_q4`], feet per minute.
pub const REPORT_RATE_STEP_FPM: f64 = 4.0;

/// The range of the vertical rate of a track whose own is unknown, feet per minute (OA-CA-065).
/// When the shell gave the newest rate the aircraft reported (`report_q4`, in steps of
/// [`REPORT_RATE_STEP_FPM`], [`NO_REPORT_RATE`] for none): `[r - m, r + m]` with
/// `m = max(RATE_INTERVAL_FLOOR_FPM, RATE_INTERVAL_FRACTION * |r|) + growth_fpm`, `growth_fpm` being
/// what the shell allows for the age of the report, widened to hold zero because an aircraft may
/// level off. Otherwise `[-own, own]` when the shell raised the bound of the track (`growth_fpm`
/// not zero, OA-CA-064), and `[-default, default]` if it did not.
///
/// When the shell also gave a range round the tracker's own rate (`tracker`, the centre and the
/// half-width in steps of [`crate::TRACKER_RANGE_STEP_FPM`], a half-width of [`crate::NO_TRACKER_RANGE`]
/// for none, OA-CA-087), widened to hold zero in the same way, it stands in for the flat default
/// range and only when it is the narrower: a track with a reported rate or a raised bound keeps its
/// own range, whatever the tracker's.
pub fn unknown_rate_range(
    default_fpm: f64,
    growth_fpm: u16,
    report_q4: i16,
    tracker: (i16, u16),
) -> (f64, f64) {
    let own = if report_q4 != crate::types::NO_REPORT_RATE {
        let r = f64::from(report_q4) * REPORT_RATE_STEP_FPM;
        let m = oa_math::max_f64(RATE_INTERVAL_FLOOR_FPM, RATE_INTERVAL_FRACTION * r.abs())
            + f64::from(growth_fpm);
        (oa_math::min_f64(r - m, 0.0), oa_math::max_f64(r + m, 0.0))
    } else if growth_fpm != 0 {
        let b = f64::from(growth_fpm);
        (-b, b)
    } else {
        (-default_fpm, default_fpm)
    };
    // The tracker's range stands in only for the flat default range: the aircraft's own report, or
    // a bound the shell raised for it, is evidence the tracker's rate does not replace, and a
    // range that excluded part of it would hide what that evidence allows (OA-CA-087).
    if tracker.1 == crate::types::NO_TRACKER_RANGE
        || report_q4 != crate::types::NO_REPORT_RATE
        || growth_fpm != 0
    {
        return own;
    }
    let r = f64::from(tracker.0) * crate::types::TRACKER_RANGE_STEP_FPM;
    let m = f64::from(tracker.1) * crate::types::TRACKER_RANGE_STEP_FPM;
    let held = (oa_math::min_f64(r - m, 0.0), oa_math::max_f64(r + m, 0.0));
    if held.1 - held.0 < own.1 - own.0 {
        held
    } else {
        own
    }
}

/// [`rate_bound`] with the range of each unknown rate given (feet per minute) instead of a bound
/// either way: an unknown rate lies within its range, and the altitude of the aircraft may have
/// moved the larger end of the range, in magnitude, times the age of its newest report either way
/// (OA-CA-065). For `(-b, b)` ranges and no drift it is [`rate_bound`] of `b`.
///
/// `drift_fpm` is, for a track of known rate, how far the rate may be from what the altitude's age
/// has moved it, feet per minute: the altitude of that track may have moved that times the age
/// either way (OA-CA-065). A pair of two known rates is bounded only if that moves something.
pub fn rate_range_bound(
    alt_ft: (f32, f32),
    rate_fpm: (f32, f32),
    age_ds: (u16, u16),
    unknown_fpm: ((f64, f64), (f64, f64)),
    drift_fpm: (f64, f64),
) -> Option<(f64, (f64, f64), f64)> {
    if !(alt_ft.0.is_finite() && alt_ft.1.is_finite()) {
        return None;
    }
    let range = |r: f32, unknown: (f64, f64)| {
        if r.is_finite() {
            (f64::from(r), f64::from(r))
        } else {
            unknown
        }
    };
    let moved = |r: f32, age: u16, unknown: (f64, f64), drift: f64| {
        let rate = if r.is_finite() {
            drift
        } else {
            oa_math::max_f64(unknown.0.abs(), unknown.1.abs())
        };
        rate / 60.0 * f64::from(age) / 10.0
    };
    let moved_ft = moved(rate_fpm.0, age_ds.0, unknown_fpm.0, drift_fpm.0)
        + moved(rate_fpm.1, age_ds.1, unknown_fpm.1, drift_fpm.1);
    if rate_fpm.0.is_finite() && rate_fpm.1.is_finite() && moved_ft == 0.0 {
        return None;
    }
    let (i, j) = (
        range(rate_fpm.0, unknown_fpm.0),
        range(rate_fpm.1, unknown_fpm.1),
    );
    Some((
        f64::from(alt_ft.1) - f64::from(alt_ft.0),
        ((j.0 - i.1) / 60.0, (j.1 - i.0) / 60.0),
        moved_ft,
    ))
}

/// The separation nearest level of those within `moved` feet either way of `dz`, signed like `dz`.
pub(crate) fn nearest_level(dz: f64, moved: f64) -> f64 {
    oa_math::copysign_canon_f64(oa_math::max_f64(dz.abs() - moved, 0.0), dz)
}

/// [`bounded_vertical_span`] when the separation `dz` is itself only known to within `moved` feet
/// either way (OA-CA-064): the union over the separations in that interval. The separation nearest
/// level starts the loss first, and a separation that makes the loss start at the end of the
/// look-ahead ends it after it, so a pair that can lose separation at all is in loss until the
/// end. `moved` zero is [`bounded_vertical_span`].
pub fn aged_vertical_span(
    dz: f64,
    dvz_lo: f64,
    dvz_hi: f64,
    moved: f64,
    v: f64,
    t_max: f64,
) -> Option<Span> {
    let nearest = nearest_level(dz, moved);
    let base = bounded_vertical_span(nearest, dvz_lo, dvz_hi, v, t_max)?;
    if moved > 0.0 {
        Some(Span {
            lo: base.lo,
            hi: t_max,
            now: base.now,
        })
    } else {
        Some(base)
    }
}

/// The intersection of two loss intervals, or `None`: a conflict needs both inside now, or an
/// overlap of positive length.
pub fn meet(h: &Span, v: &Span) -> Option<Span> {
    let lo = if h.lo > v.lo { h.lo } else { v.lo };
    let hi = if h.hi < v.hi { h.hi } else { v.hi };
    let now = h.now && v.now;
    if now || lo < hi {
        Some(Span {
            lo,
            hi: if hi < lo { lo } else { hi },
            now,
        })
    } else {
        None
    }
}

/// The time in `[0, t_max]` of the closest horizontal approach for straight-line motion, seconds
/// (zero for a relative speed taken as zero).
pub fn closest_time(rx: f64, ry: f64, vx: f64, vy: f64, t_max: f64) -> f64 {
    let a = vx * vx + vy * vy;
    if a < STATIONARY_SPEED_MPS * STATIONARY_SPEED_MPS {
        0.0
    } else {
        let tc = -(rx * vx + ry * vy) / a;
        if tc < 0.0 {
            0.0
        } else if tc > t_max {
            t_max
        } else {
            tc
        }
    }
}

/// The relative position, metres, at the time of [`closest_time`].
pub fn closest_point(rx: f64, ry: f64, vx: f64, vy: f64, t_max: f64) -> (f64, f64) {
    let t = closest_time(rx, ry, vx, vy, t_max);
    (rx + vx * t, ry + vy * t)
}

/// The smallest horizontal separation over `[0, t_max]` for straight-line motion, metres.
///
/// The square root of `x * x + y * y` at the closest point. For the stated input bounds the point
/// is finite with each coordinate at most 5e7 m (proved), so the sum is at most 5e15 and cannot
/// overflow; the correctly rounded square root of a finite value that is not negative is finite
/// and not negative.
pub fn horizontal_miss(rx: f64, ry: f64, vx: f64, vy: f64, t_max: f64) -> f64 {
    let (x, y) = closest_point(rx, ry, vx, vy, t_max);
    oa_ieee::sqrt(x * x + y * y)
}

/// The smallest vertical separation over `[0, t_max]` for straight-line motion, feet.
pub fn vertical_miss(dz: f64, dvz: f64, t_max: f64) -> f64 {
    if dvz < LEVEL_RATE_FPS && -dvz < LEVEL_RATE_FPS {
        return dz.abs();
    }
    let ze = dz + dvz * t_max;
    if (dz >= 0.0) != (ze >= 0.0) {
        0.0
    } else {
        let (a, b) = (dz.abs(), ze.abs());
        if a < b {
            a
        } else {
            b
        }
    }
}

/// The vertical part of a pair: relative altitude, relative rate (feet per second) and the
/// effective limit, feet.
// A7.2: transient, one per pair evaluation; size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertical {
    pub dz_ft: f64,
    pub dvz_fps: f64,
    pub v_eff_ft: f64,
}

/// What the prediction says of a pair in conflict.
// A7.2: transient, one per pair evaluation; size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prediction {
    /// Seconds from now to the start of the loss; zero when it is current.
    pub ttl_s: f64,
    /// The pair is inside both limits now.
    pub now: bool,
    /// Smallest predicted horizontal separation over the look-ahead, metres.
    pub h_miss_m: f64,
    /// Smallest predicted vertical separation over the look-ahead, feet; NaN when the altitude
    /// of either aircraft is unknown.
    pub v_miss_ft: f64,
}

/// The span of a pair's loss given its horizontal span `hs`: the horizontal span itself when
/// `vert` is `None` (an altitude unknown: the test is horizontal only), else its overlap with the
/// vertical loss interval. An unknown altitude never removes a conflict (proved:
/// `an_unknown_altitude_never_removes_a_conflict`).
pub fn combine_spans(hs: Option<Span>, vert: Option<&Vertical>, t_max: f64) -> Option<Span> {
    let hs = hs?;
    let vs = match vert {
        Some(z) => vertical_span(z.dz_ft, z.dvz_fps, z.v_eff_ft, t_max)?,
        None => Span {
            lo: 0.0,
            hi: t_max,
            now: true,
        },
    };
    meet(&hs, &vs)
}

/// The span of the pair's loss inside `[0, t_max]`, or `None` if no loss is predicted.
pub fn conflict_span(
    rx: f64,
    ry: f64,
    vx: f64,
    vy: f64,
    h_eff: f64,
    vert: Option<&Vertical>,
    t_max: f64,
) -> Option<Span> {
    combine_spans(horizontal_span(rx, ry, vx, vy, h_eff, t_max), vert, t_max)
}

/// The prediction for a pair, or `None` if no loss is predicted within `[0, t_max]`: the span of
/// [`conflict_span`] with the smallest horizontal and vertical separations over the look-ahead.
pub fn predict(
    rx: f64,
    ry: f64,
    vx: f64,
    vy: f64,
    h_eff: f64,
    vert: Option<&Vertical>,
    t_max: f64,
) -> Option<Prediction> {
    let m = conflict_span(rx, ry, vx, vy, h_eff, vert, t_max)?;
    Some(prediction_of(
        &m,
        horizontal_miss(rx, ry, vx, vy, t_max),
        match vert {
            Some(z) => vertical_miss(z.dz_ft, z.dvz_fps, t_max),
            None => f64::NAN,
        },
    ))
}

/// [`predict`] for a pair whose relative vertical rate is only known to lie in the range
/// `dvz_range_fps` and whose separation is known to within `moved_ft` (OA-CA-064). `hs` and
/// `h_miss_m` are the horizontal span and miss of the pair, `dz_ft` and `v_eff_ft` its vertical
/// separation and limit. The vertical interval is that of [`aged_vertical_span`], and the vertical
/// miss is that of the rate that closes most, from the separation nearest level.
pub fn predict_bounded(
    hs: &Span,
    h_miss_m: f64,
    vertical: (f64, (f64, f64), f64),
    v_eff_ft: f64,
    t_max: f64,
) -> Option<Prediction> {
    let (dz_ft, range, moved_ft) = vertical;
    let vs = aged_vertical_span(dz_ft, range.0, range.1, moved_ft, v_eff_ft, t_max)?;
    let m = meet(hs, &vs)?;
    let nearest = nearest_level(dz_ft, moved_ft);
    let best = if nearest >= 0.0 { range.0 } else { range.1 };
    Some(prediction_of(
        &m,
        h_miss_m,
        vertical_miss(nearest, best, t_max),
    ))
}

/// The prediction of a conflict span `m` and the two smallest separations: the part of
/// [`predict`] after the span and the misses are known, split off so that the spans and misses
/// are proved apart from it; it only copies its inputs and is tested, not proved.
pub fn prediction_of(m: &Span, h_miss_m: f64, v_miss_ft: f64) -> Prediction {
    Prediction {
        ttl_s: if m.now { 0.0 } else { m.lo },
        now: m.now,
        h_miss_m,
        v_miss_ft,
    }
}

#[cfg(kani)]
mod proofs {
    //! Kani proof harnesses (docs/VERIFICATION.md). Compiled only under `cargo kani`.
    use super::*;

    fn within(x: f64, m: f64) -> bool {
        x.is_finite() && x >= -m && x <= m
    }

    /// Every input of the horizontal solver inside the stated bounds.
    fn horizontal_inputs() -> (f64, f64, f64, f64, f64, f64) {
        let (rx, ry, vx, vy): (f64, f64, f64, f64) =
            (kani::any(), kani::any(), kani::any(), kani::any());
        let (h, t): (f64, f64) = (kani::any(), kani::any());
        kani::assume(within(rx, MAX_COORD_M) && within(ry, MAX_COORD_M));
        kani::assume(within(vx, MAX_REL_SPEED_MPS) && within(vy, MAX_REL_SPEED_MPS));
        kani::assume(h > 0.0 && h <= MAX_RADIUS_M);
        kani::assume(t > 0.0 && t <= MAX_LOOK_AHEAD_S);
        (rx, ry, vx, vy, h, t)
    }

    // REQ: OA-CA-018
    #[kani::proof]
    fn horizontal_span_is_finite_and_ordered_for_bounded_inputs() {
        let (rx, ry, vx, vy, h, t) = horizontal_inputs();
        if let Some(s) = horizontal_span(rx, ry, vx, vy, h, t) {
            // No NaN or infinity came out of any division, square root or product, and the
            // interval is ordered inside the look-ahead.
            assert!(s.lo.is_finite() && s.hi.is_finite());
            assert!(0.0 <= s.lo && s.lo <= s.hi && s.hi <= t);
        }
        kani::cover!(
            true,
            "horizontal_span_is_finite_and_ordered_for_bounded_inputs reaches its end"
        );
    }

    // REQ: OA-CA-019
    #[kani::proof]
    fn vertical_span_is_finite_and_ordered_for_bounded_inputs() {
        let (dz, dvz, v, t): (f64, f64, f64, f64) =
            (kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(within(dz, MAX_ALT_FT) && within(dvz, MAX_ABS_VRATE_FPS));
        kani::assume(v > 0.0 && v <= MAX_ALT_FT);
        kani::assume(t > 0.0 && t <= MAX_LOOK_AHEAD_S);
        if let Some(s) = vertical_span(dz, dvz, v, t) {
            assert!(s.lo.is_finite() && s.hi.is_finite());
            assert!(0.0 <= s.lo && s.lo <= s.hi && s.hi <= t);
        }
        // The vertical miss is finite and not negative.
        let m = vertical_miss(dz, dvz, t);
        assert!(m.is_finite() && m >= 0.0);
        kani::cover!(
            true,
            "vertical_span_is_finite_and_ordered_for_bounded_inputs reaches its end"
        );
    }

    // The proofs that follow split the horizontal solver and the miss at the square root, which
    // the proofs of the arithmetic around them take as a parameter. A composition proof is the
    // whole property (the step, the contract, the last step) only because the production code is
    // exactly that composition (the decision `step_of` and the final `prediction_of` are tested,
    // not proved): `horizontal_span` is `horizontal_step`, then `span_from_root` of
    // `oa_ieee::sqrt(disc)`; `horizontal_miss` is `closest_point`, then `oa_ieee::sqrt` of the sum
    // of squares; `predict` is `conflict_span`, `horizontal_miss` and `vertical_miss`, then
    // `prediction_of` (tested bit for bit against the unsplit code in `tests`).

    /// Bounds of what the first step hands the root step, for the stated input bounds: the
    /// squared relative speed at most 2 (4e3)^2 and the discriminant at most H^2 a, both with
    /// room for rounding; the time of closest approach at most 2 (1e6)(4e3) / (5e-5)^2.
    const A_MAX: f64 = 3.3e7;
    const DISC_MAX: f64 = 4.0e19;
    const TC_MAX: f64 = 4.0e18;
    /// The contract on the square root: for a finite `disc` in `(0, DISC_MAX]`, `root` is finite,
    /// not negative and at most this (sqrt of `DISC_MAX`, with room).
    const ROOT_MAX: f64 = 7.0e9;
    /// The bound on the horizontal coordinates of the closest point: 1e6 + 4e3 * 1e4, with room.
    const POINT_MAX: f64 = 5.0e7;

    // REQ: OA-CA-028
    #[kani::proof]
    fn the_squared_speed_and_the_discriminant_of_bounded_inputs_are_within_their_bounds() {
        let (rx, ry, vx, vy, h, _t) = horizontal_inputs();
        let hh = h * h;
        let a = vx * vx + vy * vy;
        assert!(a >= 0.0 && a <= A_MAX);
        let d = discriminant(rx, ry, vx, vy, hh, a);
        assert!(d.is_finite());
        // The upper bound that the root contract needs (a negative one is no root step).
        assert!(d <= DISC_MAX);
        kani::cover!(true, "the_squared_speed_and_the_discriminant_of_bounded_inputs_are_within_their_bounds reaches its end");
    }

    // REQ: OA-CA-028
    #[kani::proof]
    fn the_approach_time_of_bounded_inputs_is_finite_and_bounded_when_the_speed_is_not_zero() {
        let (rx, ry, vx, vy, _h, _t) = horizontal_inputs();
        let a = vx * vx + vy * vy;
        kani::assume(a >= STATIONARY_SPEED_MPS * STATIONARY_SPEED_MPS);
        assert!(within(approach_time(rx, ry, vx, vy, a), TC_MAX));
        kani::cover!(true, "the_approach_time_of_bounded_inputs_is_finite_and_bounded_when_the_speed_is_not_zero reaches its end");
    }

    // REQ: OA-CA-028
    #[kani::proof]
    fn the_span_of_a_current_pair_from_any_root_within_the_contract_is_current() {
        let (tc, a, t, root): (f64, f64, f64, f64) =
            (kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(within(tc, TC_MAX));
        kani::assume(a >= STATIONARY_SPEED_MPS * STATIONARY_SPEED_MPS && a <= A_MAX);
        kani::assume(t > 0.0 && t <= MAX_LOOK_AHEAD_S);
        // The root contract: finite, not negative, at most ROOT_MAX.
        kani::assume(root >= 0.0 && root <= ROOT_MAX);
        let s = span_from_root(true, tc, a, t, root);
        assert!(s.is_some());
        if let Some(s) = s {
            assert!(s.now && s.lo == 0.0 && 0.0 <= s.hi && s.hi <= t);
        }
        kani::cover!(true, "the_span_of_a_current_pair_from_any_root_within_the_contract_is_current reaches its end");
    }

    // REQ: OA-CA-028
    #[kani::proof]
    fn the_square_root_of_a_bounded_discriminant_meets_the_root_contract() {
        let disc: f64 = kani::any();
        kani::assume(disc.is_finite() && disc > 0.0 && disc <= DISC_MAX);
        let root = oa_ieee::sqrt(disc);
        assert!(root >= 0.0 && root <= ROOT_MAX);
        kani::cover!(
            true,
            "the_square_root_of_a_bounded_discriminant_meets_the_root_contract reaches its end"
        );
    }

    // REQ: OA-CA-028
    #[kani::proof]
    fn a_pair_inside_the_vertical_limit_now_has_a_span() {
        let (dz, dvz, v, t): (f64, f64, f64, f64) =
            (kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(within(dz, MAX_ALT_FT) && within(dvz, MAX_ABS_VRATE_FPS));
        kani::assume(v > 0.0 && v <= MAX_ALT_FT);
        kani::assume(t > 0.0 && t <= MAX_LOOK_AHEAD_S);
        if dz < v && -dz < v {
            let s = vertical_span(dz, dvz, v, t);
            assert!(s.is_some());
            if let Some(s) = s {
                assert!(s.now && s.lo == 0.0 && 0.0 <= s.hi && s.hi <= t);
            }
        }
        kani::cover!(
            true,
            "a_pair_inside_the_vertical_limit_now_has_a_span reaches its end"
        );
    }

    // The horizontal miss is the square root of the sum of squares of the closest point. The chain
    // is proved in two parts: the closest point is finite with each coordinate at most POINT_MAX
    // (this proof), and the miss of any such point is finite and not negative (the proof of
    // `the_horizontal_miss_is_finite_and_not_negative`, over the real function).
    //
    // REQ: OA-CA-029
    #[kani::proof]
    fn the_closest_point_is_finite_and_bounded() {
        let (rx, ry, vx, vy, _h, t) = horizontal_inputs();
        let (x, y) = closest_point(rx, ry, vx, vy, t);
        assert!(within(x, POINT_MAX) && within(y, POINT_MAX));
        let ct = closest_time(rx, ry, vx, vy, t);
        assert!(ct >= 0.0 && ct <= t);
        kani::cover!(
            true,
            "the_closest_point_is_finite_and_bounded reaches its end"
        );
    }

    // REQ: OA-CA-029
    #[kani::proof]
    fn the_horizontal_miss_is_finite_and_not_negative() {
        // The real `horizontal_miss`, under the inputs of the closest-point proof (the whole
        // chain in one harness, not a lemma over a free point).
        let (rx, ry, vx, vy, _h, t) = horizontal_inputs();
        let m = horizontal_miss(rx, ry, vx, vy, t);
        assert!(m.is_finite() && m >= 0.0);
        kani::cover!(
            true,
            "the_horizontal_miss_is_finite_and_not_negative reaches its end"
        );
    }

    // REQ: OA-CA-029
    #[kani::proof]
    fn a_conflict_span_of_any_ordered_horizontal_span_is_ordered_and_finite() {
        // Any ordered horizontal span inside the look-ahead (the solver's own are such: proved
        // in `horizontal_span_is_finite_and_ordered_for_bounded_inputs`), with the vertical part
        // known or unknown: the conflict span `combine_spans` gives is finite, ordered, inside the
        // look-ahead.
        let t: f64 = kani::any();
        kani::assume(t > 0.0 && t <= MAX_LOOK_AHEAD_S);
        let (lo, hi): (f64, f64) = (kani::any(), kani::any());
        kani::assume(0.0 <= lo && lo <= hi && hi <= t);
        let hs = if kani::any() {
            Some(Span {
                lo,
                hi,
                now: kani::any(),
            })
        } else {
            None
        };
        let (dz, dvz, v): (f64, f64, f64) = (kani::any(), kani::any(), kani::any());
        kani::assume(within(dz, MAX_ALT_FT) && within(dvz, MAX_ABS_VRATE_FPS));
        kani::assume(v > 0.0 && v <= MAX_ALT_FT);
        let z = Vertical {
            dz_ft: dz,
            dvz_fps: dvz,
            v_eff_ft: v,
        };
        // The vertical part known, and unknown (the horizontal span is then the test).
        let known: bool = kani::any();
        let vert = if known { Some(&z) } else { None };
        kani::cover!(hs.is_none(), "no horizontal span");
        kani::cover!(!known, "an unknown vertical part");
        let m = combine_spans(hs, vert, t);
        if let Some(m) = m {
            kani::cover!(
                known && hs.is_some(),
                "a conflict of a horizontal and a vertical span"
            );
            assert!(m.lo.is_finite() && m.hi.is_finite());
            assert!(0.0 <= m.lo && m.lo <= m.hi && m.hi <= t);
        }
    }

    // REQ: OA-CA-021
    #[kani::proof]
    fn an_unknown_altitude_never_removes_a_conflict() {
        // Any horizontal result inside the look-ahead (not only those the solver can give).
        let t_max: f64 = kani::any();
        kani::assume(t_max > 0.0 && t_max <= MAX_LOOK_AHEAD_S);
        let hs = if kani::any() {
            let (lo, hi): (f64, f64) = (kani::any(), kani::any());
            kani::assume(0.0 <= lo && lo <= hi && hi <= t_max);
            Some(Span {
                lo,
                hi,
                now: kani::any(),
            })
        } else {
            None
        };
        let (dz, dvz, v): (f64, f64, f64) = (kani::any(), kani::any(), kani::any());
        kani::assume(within(dz, MAX_ALT_FT) && within(dvz, MAX_ABS_VRATE_FPS));
        kani::assume(v > 0.0 && v <= MAX_ALT_FT);
        let z = Vertical {
            dz_ft: dz,
            dvz_fps: dvz,
            v_eff_ft: v,
        };
        let known = combine_spans(hs, Some(&z), t_max);
        let unknown = combine_spans(hs, None, t_max);
        if let Some(k) = known {
            kani::cover!(true, "a conflict with the altitude known");
            // A conflict with the altitude known is a conflict, no later and no less current,
            // with the altitude unknown; and it is the horizontal conflict itself.
            let u = unknown.unwrap();
            assert!(u.lo <= k.lo && k.hi <= u.hi);
            assert!(!k.now || u.now);
        }
        if let Some(h) = hs.filter(|h| h.now || h.lo < h.hi) {
            // With the altitude unknown the conflict is the horizontal span, whole (a span of no
            // length that is not current is no conflict, with the altitude known or not).
            let u = unknown.unwrap();
            assert!(u.lo == h.lo && u.hi == h.hi && u.now == h.now);
        }
    }
}
