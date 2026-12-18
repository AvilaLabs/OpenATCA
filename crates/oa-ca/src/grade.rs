//! The severity grade and the list order of a conflict alert (OA-CA-074). Core (pure).
//!
//! NTSB AIR-26-02 recommends (A-26-20) that the conflict alert be made "more salient and
//! meaningful ... based on the severity of the conflict triggering the alert", because the DCA
//! controllers heard one alert for every conflict, diverging or not (section 1.7.8.4). FAA
//! TC-17/61 records six supervisory controllers asking for a more salient conflict alert and a
//! change of colour inside 3 miles. Neither report gives a grade or a threshold, so the three
//! grades and the two times below are Avila Labs' own, and the one place a facility would adapt
//! them. The grade is a function of the alert and the time only, so the list, the data block and
//! the sound read one answer.
//!
//! * [`Grade::Warning`]: loss of separation now or within [`WARNING_TTL_S`] seconds.
//! * [`Grade::Caution`]: within [`CAUTION_TTL_S`] seconds.
//! * [`Grade::Advisory`]: later than that.
//!
//! A grade is the one of the most urgent prediction of the alert, which only ever gets sooner, so
//! a grade rises at once, in the cycle that finds the loss sooner, and never falls while the
//! alert is open. A time that is not a number grades [`Grade::Warning`] and lists first: an alert
//! whose urgency is unknown is shown as the most urgent, never the least.

use crate::solve::{closest_time, LEVEL_RATE_FPS, STATIONARY_SPEED_MPS};
use crate::types::{Alert, CaTrack};
use core::cmp::Ordering;

/// Time to loss at or under which the grade is [`Grade::Warning`], seconds. Ours: the 20 s a
/// controller needs to call and an aircraft to start to move (FAA TC-07/22 and the HFES 2008
/// nuisance paper) plus half of it.
pub const WARNING_TTL_S: f32 = 30.0;
/// Time to loss at or under which the grade is [`Grade::Caution`], seconds. Ours: twice
/// [`WARNING_TTL_S`].
pub const CAUTION_TTL_S: f32 = 60.0;
/// The severity of a conflict alert, least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Grade {
    Advisory = 1,
    Caution = 2,
    Warning = 3,
}

impl Grade {
    /// The grade of a time to loss, seconds; zero is a loss now. A time that is not a number is
    /// the most urgent, never the least.
    pub fn of_ttl(ttl_s: f32) -> Grade {
        if ttl_s.is_nan() || ttl_s <= WARNING_TTL_S {
            Grade::Warning
        } else if ttl_s <= CAUTION_TTL_S {
            Grade::Caution
        } else {
            Grade::Advisory
        }
    }

    /// The grade's number, 1 to 3, as the sound list and the drawing key it.
    pub const fn rank(self) -> u8 {
        self as u8
    }

    /// The tag on the data block and the connector: `CA`, `CA!` and `CA!!`.
    pub const fn tag(self) -> &'static str {
        match self {
            Grade::Advisory => "CA",
            Grade::Caution => "CA!",
            Grade::Warning => "CA!!",
        }
    }

    /// The word that starts a row of the list, at most four characters.
    pub const fn word(self) -> &'static str {
        match self {
            Grade::Advisory => "ADV",
            Grade::Caution => "CAUT",
            Grade::Warning => "WARN",
        }
    }

    /// The marks in the gap of a banner row: none, `!` and `!!`.
    pub const fn marks(self) -> &'static str {
        match self {
            Grade::Advisory => "",
            Grade::Caution => "!",
            Grade::Warning => "!!",
        }
    }
}

/// The grade of `alert`: that of its most urgent prediction, so one that finds the loss sooner
/// raises it in that cycle, and it is never lower later than it was before.
pub fn grade_at(alert: &Alert) -> Grade {
    core::cmp::max(
        Grade::of_ttl(alert.ttl_first_s),
        Grade::of_ttl(alert.ttl_peak_s),
    )
}

/// The time to loss the list orders by, seconds: the most urgent prediction of the alert; a
/// value that is not a number is the soonest possible, so it is listed first in its grade.
fn ttl_key(alert: &Alert) -> f32 {
    if alert.ttl_peak_s.is_nan() || alert.ttl_first_s.is_nan() {
        f32::NEG_INFINITY
    } else {
        oa_math::max_f32(oa_math::min_f32(alert.ttl_peak_s, alert.ttl_first_s), 0.0)
    }
}

/// The grade of an open alert, which for an alert on a list is what the list, the connector, the
/// block and the sound all read.
pub fn grade_now(alert: &Alert) -> Grade {
    grade_at(alert)
}

/// The order of the alert lists (OA-CA-074) without a last tie-break: the higher grade first, then
/// the sooner loss, then the alert open the longer. `Less` is listed first; alerts that compare
/// `Equal` keep the order the caller gives them.
pub fn list_order_cmp(a: &Alert, b: &Alert) -> Ordering {
    grade_now(b)
        .cmp(&grade_now(a))
        .then_with(|| oa_math::cmp_canon_f32(ttl_key(a), ttl_key(b)))
        .then_with(|| a.start_ns.cmp(&b.start_ns))
}

/// [`list_order_cmp`] with the lower pair of addresses last, so that equal alerts have one order.
pub fn list_order(a: &Alert, b: &Alert) -> Ordering {
    list_order_cmp(a, b).then_with(|| (a.addr_a, a.addr_b).cmp(&(b.addr_a, b.addr_b)))
}

/// The relative position of `b` from `a`, metres east and north, by the shortest way over the
/// antimeridian, and their relative velocity, metres per second.
fn relative(a: &CaTrack, b: &CaTrack) -> (f64, f64, f64, f64) {
    let mean_lat = (a.lat_deg + b.lat_deg) / 2.0;
    let cos = oa_math::cos(mean_lat * (core::f64::consts::PI / 180.0));
    let mut d_lon = b.lon_deg - a.lon_deg;
    if d_lon > 180.0 {
        d_lon -= 360.0;
    } else if d_lon < -180.0 {
        d_lon += 360.0;
    }
    const M_PER_DEG: f64 = 111_194.9;
    let (rx, ry) = (d_lon * cos * M_PER_DEG, (b.lat_deg - a.lat_deg) * M_PER_DEG);
    let vx = f64::from(b.vel_east_mps) - f64::from(a.vel_east_mps);
    let vy = f64::from(b.vel_north_mps) - f64::from(a.vel_north_mps);
    (rx, ry, vx, vy)
}

/// True when the horizontal distance of the two tracks is growing now, on the straight lines the
/// alert predicts: the closest approach is behind them and they move relative to each other. A
/// pair on one velocity keeps its distance and is not opening.
fn horizontal_opening(a: &CaTrack, b: &CaTrack) -> bool {
    let (rx, ry, vx, vy) = relative(a, b);
    let rel_sq = vx * vx + vy * vy;
    rel_sq >= STATIONARY_SPEED_MPS * STATIONARY_SPEED_MPS
        && closest_time(rx, ry, vx, vy, 1.0e4) == 0.0
        && rx * vx + ry * vy > 0.0
}

/// True when the vertical separation of the two tracks is shrinking, or may be: both altitudes
/// are known and the higher aircraft is descending relative to the lower, or climbing relative
/// to it from below, faster than a level rate, or a vertical rate is not known so a closing
/// cannot be ruled out. An altitude unknown on either track leaves the vertical out, as the
/// conflict alert does, which then judges the pair horizontally only.
fn vertical_closing(a: &CaTrack, b: &CaTrack) -> bool {
    if !a.alt_ft.is_finite() || !b.alt_ft.is_finite() {
        return false;
    }
    if !a.vrate_fpm.is_finite() || !b.vrate_fpm.is_finite() {
        return true;
    }
    let dz = f64::from(b.alt_ft) - f64::from(a.alt_ft);
    let dvz = (f64::from(b.vrate_fpm) - f64::from(a.vrate_fpm)) / 60.0;
    (dz > 0.0 && dvz < -LEVEL_RATE_FPS) || (dz < 0.0 && dvz > LEVEL_RATE_FPS)
}

/// True when the two tracks are diverging: the horizontal distance is growing now and the vertical
/// separation is not shrinking, each on the straight lines the alert predicts. A sound is withheld
/// for such a pair and for no other (OA-CA-075, OA-CA-083). A pair that keeps its distance (one
/// velocity), a pair closing vertically while it opens horizontally, and a pair whose vertical
/// rate is not known are not diverging, so the alert sounds; the tracks of the frame are the ones
/// read, so a turn that brings the pair together ends the diverging in the frame that shows it.
pub fn pair_diverging(a: &CaTrack, b: &CaTrack) -> bool {
    horizontal_opening(a, b) && !vertical_closing(a, b)
}
