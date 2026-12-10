//! The severity grade and the list order of a conflict alert (OA-CA-073). Core (pure).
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
//! A grade is fixed when the alert opens: for the first [`GRADE_HOLD_NS`] the grade is the one of
//! the time to loss at the first cycle, however the later cycles move the peak, so it cannot
//! change between the cycles in which the controller first sees it. After that the grade follows
//! the most urgent prediction of the alert, which only ever gets sooner, so a grade never falls
//! while the alert is open.

use crate::solve::closest_time;
use crate::types::{Alert, CaTrack};
use core::cmp::Ordering;

/// Time to loss at or under which the grade is [`Grade::Warning`], seconds. Ours: the 20 s a
/// controller needs to call and an aircraft to start to move (FAA TC-07/22 and the HFES 2008
/// nuisance paper) plus half of it.
pub const WARNING_TTL_S: f32 = 30.0;
/// Time to loss at or under which the grade is [`Grade::Caution`], seconds. Ours: twice
/// [`WARNING_TTL_S`].
pub const CAUTION_TTL_S: f32 = 60.0;
/// How long an alert holds the grade of its first cycle, nanoseconds: one en route update, 12 s
/// (the period of the en route radar update in TC-07/22).
pub const GRADE_HOLD_NS: i64 = 12_000_000_000;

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
    /// the least urgent, never the most.
    pub fn of_ttl(ttl_s: f32) -> Grade {
        if ttl_s <= WARNING_TTL_S {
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

/// The grade of `alert` at `now_ns`. Fixed for [`GRADE_HOLD_NS`] after the alert's start, and
/// never lower later than it was before.
pub fn grade_at(alert: &Alert, now_ns: i64) -> Grade {
    let first = Grade::of_ttl(alert.ttl_first_s);
    if now_ns.saturating_sub(alert.start_ns) < GRADE_HOLD_NS {
        return first;
    }
    first.max(Grade::of_ttl(alert.ttl_peak_s))
}

/// The time to loss the list orders by, seconds: the most urgent prediction of the alert; a
/// value that is not a number is the latest possible.
fn ttl_key(alert: &Alert) -> f32 {
    let t = alert.ttl_peak_s.min(alert.ttl_first_s);
    if t.is_nan() {
        f32::INFINITY
    } else {
        t.max(0.0)
    }
}

/// The grade of an open alert at its own last cycle, which for an alert on a list is the cycle
/// being shown: what the list, the connector, the block and the sound all read.
pub fn grade_now(alert: &Alert) -> Grade {
    grade_at(alert, alert.end_ns)
}

/// The order of the alert lists (OA-CA-073) without a last tie-break: the higher grade first, then
/// the sooner loss, then the alert open the longer. `Less` is listed first; alerts that compare
/// `Equal` keep the order the caller gives them.
pub fn list_order_cmp(a: &Alert, b: &Alert) -> Ordering {
    grade_now(b)
        .cmp(&grade_now(a))
        .then_with(|| ttl_key(a).total_cmp(&ttl_key(b)))
        .then_with(|| a.start_ns.cmp(&b.start_ns))
}

/// [`list_order_cmp`] with the lower pair of addresses last, so that equal alerts have one order.
pub fn list_order(a: &Alert, b: &Alert) -> Ordering {
    list_order_cmp(a, b).then_with(|| (a.addr_a, a.addr_b).cmp(&(b.addr_a, b.addr_b)))
}

/// True when the two tracks are moving apart, or not relative to each other, on the straight
/// lines the alert predicts: the time of the closest approach is now (the solver's own
/// [`closest_time`]). Such a pair is no reason for a sound (OA-CA-074): an alert that is open
/// because the two are inside the limits still shows, but does not sound.
pub fn pair_diverging(a: &CaTrack, b: &CaTrack) -> bool {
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
    closest_time(rx, ry, vx, vy, 1.0e4) == 0.0
}
