//! A report the position gate refuses though its own velocity explains where it is: an aircraft
//! that turned, or changed speed, harder than the gate allows for since the track's last update.

use super::{filter_resync, reject_jump, Applied, Filter};
use crate::hfilter::{HFilter, VelMeas};
use crate::params::{EXPLAINED_ERRORS, EXPLAINED_MIN_COS, UNKNOWN_VEL_SIGMA_MPS};
use crate::types::{Measurement, TrackerConfig, TrackerStats, M_RADAR_PLOT};

/// A refused report as the gate saw it: the prediction it was tested against, its place, place
/// covariance and velocity in the plane, and the time since the track's last update, seconds.
pub(super) type Refused<'a> = (&'a HFilter, [f64; 2], [f64; 3], Option<VelMeas>, f64);

/// Whether the report's velocity explains its place: the miss from where the track would be had it
/// flown straight on points the way the velocity has changed, and is no longer than that change
/// flown over the whole time since the last update, plus the errors of the two places. Never of a
/// radar plot, of a velocity whose accuracy nobody stated, or of a miss the tracker holds as a large
/// move (a place of unknown accuracy is refused only beyond that).
fn explained(m: &Measurement, seen: &Refused, cfg: &TrackerConfig) -> bool {
    let (pred, z, r, vel, dt) = *seen;
    let Some((v, _, _)) = vel else {
        return false;
    };
    let unstated = UNKNOWN_VEL_SIGMA_MPS / 2.0;
    if m.flags & M_RADAR_PLOT != 0 || f64::from(m.vel_cov_m2s2[0]) >= unstated * unstated {
        return false;
    }
    let [straight, _] = &pred.m;
    let miss = [z[0] - straight.x[0], z[1] - straight.x[1]];
    let change = [v[0] - straight.x[2], v[1] - straight.x[3]];
    let (far, by) = (
        oa_math::hypot(miss[0], miss[1]),
        oa_math::hypot(change[0], change[1]),
    );
    let var = (straight.p[0][0] + straight.p[1][1] + r[0] + r[2]) / 2.0;
    // Written so that a value that is not a number explains nothing.
    far <= cfg.confirm_move_m
        && miss[0] * change[0] + miss[1] * change[1] >= EXPLAINED_MIN_COS * far * by
        && far <= by * dt + EXPLAINED_ERRORS * oa_ieee::sqrt(var)
}

/// What becomes of a report the position gate refused: the track begins again at it where its
/// velocity explains it, as at a resynchronisation (the vertical channel kept), and otherwise it is
/// a jump.
pub(super) fn refuse(
    f: &mut Filter,
    m: &Measurement,
    seen: &Refused,
    stats: &mut TrackerStats,
    cfg: &TrackerConfig,
) -> Applied {
    if !explained(m, seen, cfg) {
        return reject_jump(f, m, stats, cfg);
    }
    *f = filter_resync(f, m);
    stats.resyncs += 1;
    Applied::Resync
}
