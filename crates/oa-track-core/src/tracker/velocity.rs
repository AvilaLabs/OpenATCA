//! The velocity shown of a track: whether it is known (OA-TRK-453), the one its aircraft last
//! reported, and that of a coast (OA-TRK-493).

use super::{blank_measurement, col, load, lookup, put, ring_ix, ring_len, Tracker, FREE};
use crate::filter::{held_difference_bound, is_held, velocity_after};
use crate::params::{
    COAST_TURN_HOLD_NS, GATE_MANOEUVRE_MPS2, HEARD_ERRORS, HEARD_OTHERS_NS, HEARD_PAIR_LEAST_NS,
    HEARD_PAIR_MOST_NS, HEARD_TURN_NS, HEARD_WAY_LEAST_NS, HEARD_WAY_MOST_NS,
    HELD_VELOCITY_LEAST_MPS, NS_PER_S, VELOCITY_KNOWN_REPORTS, VELOCITY_KNOWN_SPAN_NS,
};
use crate::source_contract::ReportKind;
use crate::types::{Measurement, M_HAS_VEL, M_VEL_UNUSED};
use oa_geo::aeqd::{frame_new, project};

/// The velocity the newest of the aircraft's own reports states, whether or not the filter took the
/// report. No row, and so no alert, reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub(super) struct Heard {
    /// The report's time, `i64::MIN` for none.
    pub(super) t_ns: i64,
    /// Radians a second, counterclockwise. Not a number where the velocity is not to be shown.
    pub(super) rate: f32,
    /// East and north at that time, sixteenths of a metre a second.
    pub(super) east: i16,
    pub(super) north: i16,
}
const _: () = assert!(core::mem::size_of::<Heard>() == 16);

impl Heard {
    pub(super) const NONE: Heard = Heard {
        t_ns: i64::MIN,
        rate: f32::NAN,
        east: 0,
        north: 0,
    };

    /// The velocity `(east, north)` stated at `t_ns`, m/s.
    fn new(t_ns: i64, (east, north): (f64, f64), rate: f64) -> Heard {
        let sixteenths = |mps: f64| oa_ieee::round(mps * 16.0) as i16;
        Heard {
            t_ns,
            rate: rate as f32,
            east: sixteenths(east),
            north: sixteenths(north),
        }
    }

    fn velocity(&self) -> (f64, f64) {
        (f64::from(self.east) / 16.0, f64::from(self.north) / 16.0)
    }
}

fn seconds(ns: i64) -> f64 {
    ns as f64 / NS_PER_S as f64
}

/// `(east, north)` turned counterclockwise by `angle`.
fn turned((east, north): (f64, f64), angle: f64) -> (f64, f64) {
    let (sin, cos) = oa_math::sin_cos(angle);
    (east * cos - north * sin, north * cos + east * sin)
}

/// The aircraft's own word, sent direct or repeated by ADS-R.
fn is_own(m: &Measurement) -> bool {
    let kind = ReportKind::of_sensor(m.sensor);
    matches!(kind, Some(ReportKind::Direct | ReportKind::Adsr))
}

/// Whether the way flown to `m` from `from`, the aircraft's report before it, contradicts the
/// velocity `m` states.
fn contradicted(m: &Measurement, from: &Measurement) -> bool {
    let deg = |e7: i32| f64::from(e7) * 1.0e-7;
    let frame = frame_new(deg(from.lat_e7), deg(from.lon_e7));
    let (x, y) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
    let s = seconds(m.toa_ns.saturating_sub(from.toa_ns));
    let [place, before, speed] =
        [m.pos_cov_m2, from.pos_cov_m2, m.vel_cov_m2s2].map(|[e, _, n]| f64::from(e.max(n)));
    let error = oa_ieee::sqrt((place + before) / (s * s) + speed);
    let turning = GATE_MANOEUVRE_MPS2 * oa_math::max_f64(s / 2.0, 1.0);
    let (east, north) = (f64::from(m.vel_east_mps), f64::from(m.vel_north_mps));
    oa_math::hypot(x / s - east, y / s - north) > HEARD_ERRORS * error + turning
}

/// What `m` says of its aircraft's velocity, with the turn rate of its own last two; to be asked
/// before the track takes `m`. `None` where it says nothing newer than what was heard.
fn said_by(t: &Tracker, slot: usize, m: &Measurement) -> Option<Heard> {
    let last = col(&t.heard, slot, Heard::NONE).t_ns;
    // One of a clock since set back is no longer the newest.
    let newest = m.toa_ns > last || last > t.clock_ns;
    if !(is_own(m) && newest) {
        return None;
    }
    let earlier = |least: i64, most: i64, needed: u8| {
        (0..ring_len(t, slot))
            .rev()
            .map(|k| col(&t.ring_m, ring_ix(t, slot, k), blank_measurement()))
            .find(|r| is_own(r) && r.flags & needed == needed && m.toa_ns - r.toa_ns >= least)
            .filter(|r| m.toa_ns - r.toa_ns <= most)
    };
    let velocity = (f64::from(m.vel_east_mps), f64::from(m.vel_north_mps));
    if m.flags & M_HAS_VEL == 0 {
        // What the aircraft said before stands until its next report, and this is it.
        return Some(Heard::new(m.toa_ns, velocity, f64::NAN));
    }
    let way = earlier(HEARD_WAY_LEAST_NS, HEARD_WAY_MOST_NS, 0);
    if way.is_some_and(|from| contradicted(m, &from)) {
        return Some(Heard::new(m.toa_ns, velocity, f64::NAN));
    }
    let pair = earlier(HEARD_PAIR_LEAST_NS, HEARD_PAIR_MOST_NS, M_HAS_VEL);
    let rate = pair.map_or(0.0, |r| {
        let (e, n) = (f64::from(r.vel_east_mps), f64::from(r.vel_north_mps));
        let (across, along) = (
            e * velocity.1 - n * velocity.0,
            e * velocity.0 + n * velocity.1,
        );
        oa_math::atan2(across, along) / seconds(m.toa_ns - r.toa_ns)
    });
    Some(Heard::new(m.toa_ns, velocity, rate))
}

/// [`said_by`], and the count of updates refused as numbers before this one.
pub(super) fn heard_of(t: &Tracker, slot: usize, m: &Measurement) -> (Option<Heard>, u64) {
    (said_by(t, slot, m), t.stats.numerical_refused)
}

/// The velocity heard of the track just begun in `slot` from `m`.
pub(super) fn begin_heard(t: &mut Tracker, slot: usize, m: &Measurement) {
    put(&mut t.heard, slot, Heard::NONE);
    let said = heard_of(t, slot, m);
    note_heard(t, slot, m, said);
}

/// Keeps what [`heard_of`] made of `m`, once the track has taken or refused it: at the smaller of
/// the aircraft's turn rate and the filter's, none where they turn apart, and brought up by the lag
/// of the velocity. A later report of another kind that the track took ends what was heard.
pub(super) fn note_heard(
    t: &mut Tracker,
    slot: usize,
    m: &Measurement,
    (said, refused): (Option<Heard>, u64),
) {
    if t.stats.numerical_refused != refused {
        return;
    }
    let Some(said) = said else {
        let mut heard = col(&t.heard, slot, Heard::NONE);
        let took = col(&t.last_ns, slot, 0) == m.toa_ns;
        if took && m.toa_ns > heard.t_ns.saturating_add(HEARD_OTHERS_NS) {
            heard.rate = f32::NAN;
            put(&mut t.heard, slot, heard);
        }
        return;
    };
    let own = f64::from(said.rate);
    let filter = t.cur.get(slot).map_or(0.0, |f| f.turn_rate());
    let rate = if own.is_nan() || own.abs() <= filter.abs() {
        own
    } else {
        filter
    };
    let rate = if own * filter < 0.0 { 0.0 } else { rate };
    let velocity = turned(said.velocity(), rate * f64::from(m.vel_lag_s));
    put(&mut t.heard, slot, Heard::new(m.toa_ns, velocity, rate));
}

/// `m` as the ring keeps it: marked when it carries a velocity that was not used.
pub(super) fn as_kept(m: &Measurement, velocity_used: bool) -> Measurement {
    let mut kept = *m;
    kept.flags &= !M_VEL_UNUSED;
    if !velocity_used {
        kept.flags |= M_VEL_UNUSED;
    }
    kept
}

/// The track's own expected update interval, or the configured one.
fn expected_ns(t: &Tracker, slot: usize) -> i64 {
    let own = col(&t.expected_ns, slot, 0);
    if own > 0 {
        own
    } else {
        t.cfg.expected_interval_ns
    }
}

pub(super) fn track_is_coasting(t: &Tracker, slot: usize, at_ns: i64) -> bool {
    let limit = t
        .cfg
        .coast_after_intervals
        .saturating_mul(expected_ns(t, slot));
    at_ns
        .checked_sub(col(&t.last_ns, slot, 0))
        .is_none_or(|age| age > limit)
}

/// The velocity to show (east and north, m/s) for the track of `key` in a row of the time `at_ns`
/// where it is not the row's own (OA-TRK-493): the one the aircraft's newest own report states,
/// turned on for [`HEARD_TURN_NS`] at most and then held, unless the way flown contradicts it, reports
/// of another kind came after it or the track is held on the ground. Else that of the forecast no
/// further past the filter's newest update than a report is due, since no report says that a turn
/// goes on beyond it. `None` where the row's own is shown. The rows, and so the alerts that read
/// them, keep theirs.
pub fn tracker_shown_velocity(t: &Tracker, key: u32, at_ns: i64) -> Option<(f32, f32)> {
    let slot = lookup(t, key).filter(|&slot| col(&t.state, slot, FREE) != FREE)?;
    let f = t.cur.get(slot)?;
    let heard = col(&t.heard, slot, Heard::NONE);
    if !heard.rate.is_nan() && heard.t_ns <= t.clock_ns && !f.is_held() {
        let on_ns = at_ns.saturating_sub(heard.t_ns).clamp(0, HEARD_TURN_NS);
        let (east, north) = turned(heard.velocity(), f64::from(heard.rate) * seconds(on_ns));
        return Some((east as f32, north as f32));
    }
    let hold_ns = i64::max(COAST_TURN_HOLD_NS, expected_ns(t, slot));
    if f.t_ns.saturating_add(hold_ns) >= at_ns {
        return None;
    }
    // The margin covers the rounding of the two velocities to what a row states.
    let most = held_difference_bound(f, hold_ns, at_ns.saturating_sub(f.t_ns));
    if most < HELD_VELOCITY_LEAST_MPS - 0.001 {
        return None;
    }
    velocity_after(f, hold_ns)
}

/// Whether the track's speed and heading are published as known (OA-TRK-453): one of its reports
/// since it began, or began again, or last came back after a gap longer than the coast rule,
/// carried a velocity the filter used, or there are [`VELOCITY_KNOWN_REPORTS`] of those reports and they span
/// [`VELOCITY_KNOWN_SPAN_NS`] (as far back as the ring holds). Read from the ring of the newest reports, which a restart empties;
/// the filter's own velocity is not touched by it. A held track's zero is no report's, so its
/// speed is not known.
pub(super) fn velocity_known(t: &Tracker, slot: usize) -> bool {
    if is_held(&load(&t.cur, slot)) {
        return false;
    }
    let n = ring_len(t, slot);
    let at = |k: usize| col(&t.ring_m, ring_ix(t, slot, k), blank_measurement());
    let limit = t
        .cfg
        .coast_after_intervals
        .saturating_mul(expected_ns(t, slot));
    // The reports of the run since the last gap past the coast rule.
    let from = (1..n)
        .rev()
        .find(|&k| at(k).toa_ns.saturating_sub(at(k - 1).toa_ns) > limit)
        .unwrap_or(0);
    if (from..n).any(|k| at(k).flags & (M_HAS_VEL | M_VEL_UNUSED) == M_HAS_VEL) {
        return true;
    }
    n - from >= VELOCITY_KNOWN_REPORTS
        && at(n - 1).toa_ns.saturating_sub(at(from).toa_ns) >= VELOCITY_KNOWN_SPAN_NS
}
