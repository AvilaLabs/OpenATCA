//! A track held on the ground (OA-TRK-454): the hold, and how a report ends it.

use super::{dwell_decay, Filter, StoredFilter};
use crate::hfilter::{h_hold, h_predict, h_release, HFilter};
use crate::params::{HOLD_END_ROLL_M, HOLD_END_VEL_STD, H_PRIOR_VEL_STD, NS_PER_S};
use crate::types::{Measurement, M_RADAR_PLOT};
use crate::vfilter::v_predict;

/// Holds the filter on the ground at `at_ns`: the state predicted to that time, then still, with the
/// velocity known to [`crate::params::GROUND_HOLD_VEL_STD`]. A time not after the filter's own
/// holds it where it is. False, nothing changed, if the prediction fails.
pub(crate) fn filter_hold(f: &mut Filter, at_ns: i64) -> bool {
    let dt = i64::max(at_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    let u = dwell_decay(dt);
    let Some(pred) = h_predict(&f.h, dt, u, f.h_mode) else {
        return false;
    };
    f.h = h_hold(&pred, crate::params::GROUND_HOLD_VEL_STD);
    if f.has_alt != 0 {
        f.v = v_predict(&f.v, dt, u);
    }
    f.t_ns = i64::max(at_ns, f.t_ns);
    true
}

/// Whether `m` ends a hold on `f`: the first report after it that is not a radar plot (a plot
/// corrects a held track's place and leaves it held).
pub(crate) fn hold_ends(f: &Filter, m: &Measurement) -> bool {
    m.flags & M_RADAR_PLOT == 0 && m.toa_ns > f.t_ns && is_held(f)
}

/// Whether `f` is as a hold leaves it. Only the two-model filter can tell: with one straight model
/// a track that has not moved is in the very same state.
pub(crate) fn is_held(f: &Filter) -> bool {
    f.h_mode == 0 && StoredFilter::new(f).is_held()
}

/// The prediction `m` is set against. A hold's zero velocity is the tracker's choice and no
/// measurement, so for the report that ends one the position is spread by [`roll_vel_std`] over
/// `dt`, and the velocity is a new track's at the report's own time: the position says nothing of
/// the motion.
pub(super) fn predicted(f: &Filter, m: &Measurement, dt: f64, u: f64) -> Option<HFilter> {
    if !hold_ends(f, m) {
        return h_predict(&f.h, dt, u, f.h_mode);
    }
    let rolled = h_release(&f.h, f.h_mode, roll_vel_std(dt));
    let wide = h_predict(&rolled, dt, u, f.h_mode)?;
    Some(h_release(&wide, f.h_mode, H_PRIOR_VEL_STD))
}

/// The speed an axis, one standard deviation, that spreads the position of the report that ends a
/// hold, `dt` s after the last ground report: max(25 m/s, min(150 m/s, 400 m / dt)). The held
/// position is as old as the hold's beginning. Under 2.7 s that is 150 m/s x `dt`, less than the
/// 400 m, so a long roll has its first report or two refused.
fn roll_vel_std(dt: f64) -> f64 {
    let roll = oa_math::min_f64(H_PRIOR_VEL_STD, HOLD_END_ROLL_M / dt);
    oa_math::max_f64(HOLD_END_VEL_STD, roll)
}
