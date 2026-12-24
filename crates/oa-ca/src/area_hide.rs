//! Whether an area inhibit hides the alert of a pair (OA-CA-035).

use oa_geo::aeqd::{unproject, Frame};
use oa_safety::inhibit::InhibitPlace;

use crate::cycle::{mid_lon, track_ranges};
use crate::solve::Prediction;
use crate::types::CaTrack;

/// How long after the last cycle in conflict that no area held a pair an area may hide again an
/// alert one has let go, seconds (OA-CA-035, where the count of aircraft that alternate between two readings, from
/// which it was chosen, is).
pub const AREA_REHIDE_S: u32 = 60;

/// [`crate::Alert::area_shown`] of an alert no area has hidden, and of one an area hides now; a
/// second is written as itself plus the number of these.
const NEVER: u32 = 0;
const HIDDEN: u32 = 1;
const FIRST_SECOND: u32 = 2;

/// Whether the areas hide the alert at `t_ns`, and what it then keeps in `area_shown`. `held` is
/// whether one holds the pair now. A pair none holds is shown at once; one held again stays shown
/// until it has been held for [`AREA_REHIDE_S`], so an aircraft whose altitude goes up and down over
/// the end of a band does not hide and show the alert by turns. The first time it is held hides it.
/// `partly` is whether an area holds the loss of some of the predictions but none that of all: such a
/// pair counts as one an area has hidden and let go, so the next hold does not hide it at once.
pub(crate) fn area_hides(area_shown: u32, held: bool, partly: bool, t_ns: i64) -> (bool, u32) {
    let second = u32::try_from(i64::div_euclid(t_ns, 1_000_000_000)).unwrap_or(0);
    let now = second.saturating_add(FIRST_SECOND);
    match (area_shown, held) {
        (NEVER, false) if !partly => (false, NEVER),
        (_, false) => (false, now),
        (NEVER | HIDDEN, true) => (true, HIDDEN),
        (last_out, true) if now.saturating_sub(last_out) < AREA_REHIDE_S => (false, last_out),
        (_, true) => (true, HIDDEN),
    }
}

/// Where the pair of an evaluation is and how it moves, in the frame of its first track: the place of
/// the second, and both velocities, metres and metres per second.
// A7.2: transient, size guard waived
#[derive(Clone, Copy, Debug)]
pub(crate) struct Motion {
    pub(crate) frame: Frame,
    pub(crate) second: (f64, f64),
    pub(crate) velocities: ((f64, f64), (f64, f64)),
    /// The bound of a vertical rate nothing else bounds, feet per minute.
    pub(crate) vrate_bound_fpm: f64,
    /// The predictions with less than what the coasting or uncertain tracks add to the vertical limit:
    /// without it, and with that of one track when both add it. None for one that finds no conflict.
    pub(crate) lesser: [Option<Prediction>; 2],
}

/// The places an area must hold for the predicted loss: those of [`loss_places`] for the prediction `p`
/// and for each with less of the coast allowance, six for each whose loss is not now, and how many such
/// predictions there are. The allowance makes a loss sooner, so nearer, and must not bring it into an
/// area that a loss with less of it is out of.
pub(crate) fn all_loss_places(
    motion: &Motion,
    tracks: [&CaTrack; 2],
    p: &Prediction,
) -> ([[InhibitPlace; 6]; 3], usize) {
    let mut places = [[(0, 0, None); 6]; 3];
    let mut n = 0;
    let to_come = core::iter::once(p).chain(motion.lesser.iter().flatten());
    for (six, p) in places.iter_mut().zip(to_come.filter(|p| !p.now)) {
        *six = loss_places(motion, tracks, p.ttl_s);
        n += 1;
    }
    (places, n)
}

/// Where the pair is predicted to be `ttl_s` seconds from now, at the start of its loss: each
/// aircraft and the midpoint, each at the lowest and the highest altitude it can have by then. A
/// known rate gives one altitude; an unknown one the range of rates the prediction uses (OA-CA-064),
/// so an area holds the aircraft only when its band holds the whole range. The altitude is taken as
/// it was reported: what it may have changed since its report is not added. Every altitude is `None`,
/// which no area holds, when one now is unknown or the chart does not reach the place.
fn loss_places(motion: &Motion, tracks: [&CaTrack; 2], ttl_s: f64) -> [InhibitPlace; 6] {
    const NOWHERE: [InhibitPlace; 6] = [(0, 0, None); 6];
    let [oi, oj] = tracks;
    let ((vix, viy), (vjx, vjy)) = motion.velocities;
    let (x, y) = motion.second;
    let (Some(a), Some(b)) = (
        unproject(&motion.frame, vix * ttl_s, viy * ttl_s),
        unproject(&motion.frame, x + vjx * ttl_s, y + vjy * ttl_s),
    ) else {
        return NOWHERE;
    };
    let (range_a, range_b) = track_ranges(motion.vrate_bound_fpm, (oi, oj));
    let altitudes = |o: &CaTrack, unknown: (f64, f64)| {
        let rate = f64::from(o.vrate_fpm);
        let (lo, hi) = if rate.is_finite() {
            (rate, rate)
        } else {
            unknown
        };
        [lo, hi].map(|r| f64::from(o.alt_ft) + r * ttl_s / 60.0)
    };
    let ([a_lo, a_hi], [b_lo, b_hi]) = (altitudes(oi, range_a), altitudes(oj, range_b));
    let mid = ((a.0 + b.0) / 2.0, mid_lon(a.1, b.1));
    [
        (a, a_lo),
        (a, a_hi),
        (b, b_lo),
        (b, b_hi),
        (mid, (a_lo + b_lo) / 2.0),
        (mid, (a_hi + b_hi) / 2.0),
    ]
    .map(|((lat, lon), z)| {
        (
            oa_ieee::round(lat * 1.0e7) as i32,
            oa_ieee::round(lon * 1.0e7) as i32,
            z.is_finite().then(|| oa_ieee::round(z) as i32),
        )
    })
}
