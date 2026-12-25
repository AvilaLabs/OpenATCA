//! Time alignment of the radars (OA-TRK-491, off by default): each radar's plots are stamped some
//! constant away from the time their positions belong to, and the constant differs between radars.
//! At speed the difference puts one radar's plots outside the gate of a track the others feed, and
//! three such plots start a second track of the aircraft.
//!
//! With it on ([`fusion_set_time_align`]) the fusion keeps one number per radar, the seconds its
//! stamps are from the time of their positions (negative: the position is older than the stamp).
//!
//! **Use.** No plot is moved in time, so nothing is late and nothing runs behind. Where an
//! anonymous plot meets a track its place is carried along the track's own velocity over the
//! radar's shift, to where the aircraft would be at the stamp, and the uncertainty of the shift is
//! added to the plot's covariance ([`carried`]). The gate, the cost and the update all see the
//! carried plot. A plot with no track keeps its place; a track born of a shifted radar's plots is
//! carried by the velocity its own plots give when it is confirmed. A plot that names its track by
//! a Mode S address is not carried.
//!
//! **Learning.** A plot the association gives to a track of [`TIME_ALIGN_MIN_SPEED_MPS`] or more
//! lies some distance along the track's course from the forecast; over the speed that is seconds.
//! When ADS-B has fed the track within [`TIME_ALIGN_ADSB_FRESH_NS`] the track is at true time and
//! the sample is the radar's own number. Otherwise, when the track's last plot was another
//! radar's, the two plots themselves give the difference between the two radars, and half of the
//! correction goes to each with opposite signs: the sum of the radars' numbers is not changed by
//! it, so what ADS-B taught is kept when ADS-B stops and the part the radars share cannot drift.
//!
//! **What is used.** Radars joined by such samples are a group. A group in which ADS-B has
//! taught some radar uses its numbers as they are. A group ADS-B never taught uses the
//! differences only, from the middle of its least late radars (those within the dead band of
//! the least late one), and each of its radars says so ([`TimeAlign::anchored`] is false). A
//! number under [`TIME_ALIGN_DEAD_S`] is not clearly a shift and the radar is left alone. A shift
//! in use is held: it moves when the number is a whole step from it, and is dropped, or its radar
//! counted among the least late again, only under [`TIME_ALIGN_DEAD_OFF_S`].

use super::bytes::{read_list, read_table, write_list, write_map};
use super::{fusion_last_adsb_ns, Fusion};
use crate::fixed_map::FixedMap;
use crate::params::NS_PER_S;
use crate::shell::tracker::{tracker_has_key, tracker_predict_checked};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_geo::aeqd::{frame_new, project, unproject};
use oa_track_core::types::{to_e7, Measurement, OutRow};

/// Slower tracks have no course to read a time along, metres per second.
pub const TIME_ALIGN_MIN_SPEED_MPS: f64 = 50.0;
/// A plot further than this along the course, in seconds, is not a sample.
pub const TIME_ALIGN_CLIP_S: f64 = 3.0;
/// The share of each sample added to a radar's number once it has many samples.
pub const TIME_ALIGN_GAIN: f64 = 1.0 / 1024.0;
/// A radar's first samples count for more: sample `n` (from 0) adds 1 / (`n` + this) of itself,
/// until that is the share above.
pub const TIME_ALIGN_FIRST_SAMPLES: f64 = 64.0;
/// The largest shift either way, seconds.
pub const TIME_ALIGN_MAX_S: f64 = 3.0;
/// The shift in use moves in steps of this, ns (a sixteenth of a second).
pub const TIME_ALIGN_QUANTUM_NS: i64 = NS_PER_S / 16;
/// A number smaller than this is not used: the radar has no clear shift. Seconds.
pub const TIME_ALIGN_DEAD_S: f64 = 0.5;
/// A shift in use is dropped only when the number falls under this, seconds; and a radar being
/// carried is one of those its group is measured from only within this of the least late.
pub const TIME_ALIGN_DEAD_OFF_S: f64 = 0.25;
/// A shift in use stays until the number is this far from it, seconds (one step), so a number
/// that wanders across a rounding step does not move the radar's plots each time.
pub const TIME_ALIGN_HOLD_S: f64 = 1.0 / 16.0;
/// Samples a radar needs before its number is used, and ADS-B samples before it anchors a group.
pub const TIME_ALIGN_MIN_SAMPLES: u32 = 64;
/// A track ADS-B fed this recently is at true time, ns.
pub const TIME_ALIGN_ADSB_FRESH_NS: i64 = 5 * NS_PER_S;
/// Two plots of a track further apart in time than this are not compared, seconds.
pub const TIME_ALIGN_PAIR_MAX_S: f64 = 30.0;
/// One sigma of a shift in use, seconds: added along the track's course to a carried plot.
pub const TIME_ALIGN_SHIFT_SIGMA_S: f64 = 0.25;

/// One radar's time alignment. Plain data (A1); A7.2: cold, one per radar.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TimeAlign {
    /// The radar's number: seconds from its stamps to the time of their positions.
    pub offset_s: f64,
    /// Samples taken, of both kinds.
    pub samples: u32,
    /// Samples taken against tracks ADS-B fed.
    pub adsb_samples: u32,
    /// The shift in use, ns (0: the radar is left alone).
    pub shift_ns: i64,
    /// ADS-B has taught a radar of this radar's group; false: the shift in use is the difference
    /// from the group's least late radar.
    pub anchored: bool,
}

/// The alignment of every radar. A7.2: cold, one per fusion.
pub(super) struct AlignState {
    radars: Vec<TimeAlign>,
    /// Union-find parent of each radar: radars joined by a sample of their difference.
    parent: Vec<u16>,
    /// Per track, the plot it took last: the radar, the stamp and the place as it was applied.
    last: FixedMap<u32, (u16, i64, i32, i32)>,
    last_max: usize,
}

impl AlignState {
    pub(super) fn write(&self, enc: &mut Enc) -> Result<(), CodecError> {
        let AlignState {
            radars,
            parent,
            last,
            // The tracker's track limit.
            last_max: _,
        } = self;
        write_list(radars, radars.len(), "fusion.time_align", enc)?;
        write_list(parent, radars.len(), "fusion.time_align", enc)?;
        write_map(last, last.slot_count(), "fusion.time_align", enc)
    }

    pub(super) fn read(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        let sites = self.radars.len();
        read_list(&mut self.radars, sites, "fusion.time_align", dec)?;
        read_list(&mut self.parent, sites, "fusion.time_align", dec)?;
        let whole = self.radars.len() == sites && self.parent.len() == sites;
        let known = self.parent.iter().all(|&p| usize::from(p) < sites);
        refuse_unless(whole && known, "fusion.time_align")?;
        read_table(&mut self.last, "fusion.time_align", dec)
    }
}

/// Turns the time alignment on or off. Off (the default) nothing is carried and the fusion's
/// output is the same as without it; turning it off drops what was learned.
pub fn fusion_set_time_align(f: &mut Fusion, on: bool) {
    if !on {
        f.time_align = None;
    } else if f.time_align.is_none() {
        let n = f.sites.len();
        let last_max = f.cfg.tracker.max_tracks;
        f.time_align = Some(Box::new(AlignState {
            radars: vec![TimeAlign::default(); n],
            parent: (0..n)
                .map(|i| u16::try_from(i).unwrap_or(u16::MAX))
                .collect(),
            last: FixedMap::new(last_max.saturating_mul(2)),
            last_max,
        }));
    }
}

/// Each radar's time alignment, in site order; empty with it off.
pub fn fusion_time_align(f: &Fusion) -> &[TimeAlign] {
    f.time_align.as_ref().map_or(&[], |a| a.radars.as_slice())
}

/// Sets a radar's number as if ADS-B had taught it.
#[cfg(test)]
pub(super) fn set_offset(f: &mut Fusion, radar: usize, offset_s: f64) {
    let Some(a) = f.time_align.as_mut() else {
        return;
    };
    if let Some(t) = a.radars.get_mut(radar) {
        t.offset_s = offset_s.clamp(-TIME_ALIGN_MAX_S, TIME_ALIGN_MAX_S);
        t.samples = t.samples.max(TIME_ALIGN_MIN_SAMPLES);
        t.adsb_samples = t.adsb_samples.max(TIME_ALIGN_MIN_SAMPLES);
    }
    settle(a);
}

/// The shift in use for a radar's plots, seconds (0 with the alignment off).
pub(super) fn shift_s(f: &Fusion, radar: usize) -> f64 {
    f.time_align
        .as_ref()
        .and_then(|a| a.radars.get(radar))
        .map_or(0.0, |t| t.shift_ns as f64 / NS_PER_S as f64)
}

/// The measurement `m` of a plot whose radar's shift is `shift_s`, carried to where the aircraft
/// would be at the stamp if it flew `vel` (east, north, m/s) meanwhile: its place moved by the
/// velocity over minus the shift, and its covariance widened by the shift's own uncertainty along
/// the velocity. `None` if the place cannot be represented.
pub(super) fn carried(m: &Measurement, shift_s: f64, vel: (f64, f64)) -> Option<Measurement> {
    if shift_s == 0.0 || !(vel.0.is_finite() && vel.1.is_finite()) {
        return Some(*m);
    }
    let frame = frame_new(f64::from(m.lat_e7) / 1.0e7, f64::from(m.lon_e7) / 1.0e7);
    let (lat, lon) = unproject(&frame, -shift_s * vel.0, -shift_s * vel.1)?;
    // The track's doubt of its own velocity is in the track's covariance already: added here
    // again it would open a coasting track's gate, so only the shift's own doubt is added.
    let s2 = TIME_ALIGN_SHIFT_SIGMA_S * TIME_ALIGN_SHIFT_SIGMA_S;
    let add = [s2 * vel.0 * vel.0, s2 * vel.0 * vel.1, s2 * vel.1 * vel.1];
    let mut out = *m;
    out.lat_e7 = to_e7(lat)?;
    out.lon_e7 = to_e7(lon)?;
    for (c, a) in out.pos_cov_m2.iter_mut().zip(add) {
        if a.is_finite() {
            *c += a as f32;
        }
    }
    Some(out)
}

/// The plot's measurement against the track `key`, carried over the radar's shift by the track's
/// velocity at the stamp. With no shift in use it is the measurement as it is.
pub(super) fn carried_to_track(f: &Fusion, radar: usize, key: u32, m: &Measurement) -> Measurement {
    if shift_s(f, radar) == 0.0 {
        return *m;
    }
    let Ok((full, _, _)) = tracker_predict_checked(&f.tracker, key, m.toa_ns) else {
        return *m;
    };
    let vel = [f64::from(full.vel_east_mps), f64::from(full.vel_north_mps)];
    carried_by(f, radar, m, vel)
}

/// The measurement `m` of a plot of `radar`, carried over the radar's shift by the velocity `vel`
/// (east, north, m/s) of the track it is compared with.
pub(super) fn carried_by(f: &Fusion, radar: usize, m: &Measurement, vel: [f64; 2]) -> Measurement {
    carried(m, shift_s(f, radar), (vel[0], vel[1])).unwrap_or(*m)
}

/// The first `n` plots of a candidate of `radar` about to become a track, carried over the radar's
/// shift by the velocity from the first of them to the last.
pub(super) fn carried_candidate<const N: usize>(
    f: &Fusion,
    radar: usize,
    mut meas: [Measurement; N],
    n: usize,
) -> [Measurement; N] {
    let s = shift_s(f, radar);
    let taken = meas.get_mut(..n).unwrap_or(&mut []);
    let (Some(first), Some(last)) = (taken.first().copied(), taken.last().copied()) else {
        return meas;
    };
    let dt = (last.toa_ns - first.toa_ns) as f64 / NS_PER_S as f64;
    if s == 0.0 || dt <= 0.0 {
        return meas;
    }
    let frame = frame_new(
        f64::from(first.lat_e7) / 1.0e7,
        f64::from(first.lon_e7) / 1.0e7,
    );
    let (x, y) = project(
        &frame,
        f64::from(last.lat_e7) / 1.0e7,
        f64::from(last.lon_e7) / 1.0e7,
    );
    for m in taken {
        if let Some(c) = carried(m, s, (x / dt, y / dt)) {
            *m = c;
        }
    }
    meas
}

/// The residual of the plot `m` against the prediction `row`: the offset east and north, and the
/// sum of the two covariances.
pub(super) fn plot_offset(row: &OutRow, m: &Measurement) -> ([f64; 2], [f64; 3]) {
    let frame = frame_new(f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
    let (x, y) = project(
        &frame,
        f64::from(m.lat_e7) / 1.0e7,
        f64::from(m.lon_e7) / 1.0e7,
    );
    let (z, p) = (m.pos_cov_m2.map(f64::from), row.pos_cov_m2.map(f64::from));
    ([x, y], [z[0] + p[0], z[1] + p[1], z[2] + p[2]])
}

fn root(parent: &mut [u16], mut i: usize) -> usize {
    while let Some(&p) = parent.get(i) {
        if usize::from(p) == i {
            break;
        }
        // Halve the path.
        let grand = parent.get(usize::from(p)).copied().unwrap_or(p);
        if let Some(slot) = parent.get_mut(i) {
            *slot = grand;
        }
        i = usize::from(grand);
    }
    i
}

/// The shift each radar uses, from the numbers as they stand: per group the base (nothing where
/// ADS-B taught one of its radars, else the largest number of its radars with enough samples),
/// then the dead band, the quantum and the bound.
fn settle(a: &mut AlignState) {
    let n = a.radars.len();
    let mut anchored = vec![false; n];
    let mut base = vec![f64::NEG_INFINITY; n];
    for i in 0..n {
        let r = root(&mut a.parent, i);
        let Some(t) = a.radars.get(i).copied() else {
            continue;
        };
        if let (Some(an), Some(b)) = (anchored.get_mut(r), base.get_mut(r)) {
            *an |= t.adsb_samples >= TIME_ALIGN_MIN_SAMPLES;
            if t.samples >= TIME_ALIGN_MIN_SAMPLES {
                *b = b.max(t.offset_s);
            }
        }
    }
    // The radars within the dead band of a group's least late one are left alone together, so
    // the others are measured from the middle of them, not from the one that happens to be top.
    let mut sum = vec![0.0f64; n];
    let mut count = vec![0u32; n];
    for i in 0..n {
        let r = root(&mut a.parent, i);
        let (Some(t), Some(b)) = (a.radars.get(i), base.get(r).copied()) else {
            continue;
        };
        let near = if t.shift_ns == 0 {
            TIME_ALIGN_DEAD_S
        } else {
            TIME_ALIGN_DEAD_OFF_S
        };
        if t.samples >= TIME_ALIGN_MIN_SAMPLES && b - t.offset_s < near {
            if let (Some(s), Some(c)) = (sum.get_mut(r), count.get_mut(r)) {
                *s += t.offset_s;
                *c += 1;
            }
        }
    }
    let max_ns = (TIME_ALIGN_MAX_S * NS_PER_S as f64) as i64;
    for i in 0..n {
        let r = root(&mut a.parent, i);
        let an = anchored.get(r).copied().unwrap_or(false);
        let b = match (sum.get(r), count.get(r)) {
            (Some(s), Some(c)) if *c > 0 => s / f64::from(*c),
            _ => base.get(r).copied().unwrap_or(0.0),
        };
        let Some(t) = a.radars.get_mut(i) else {
            continue;
        };
        t.anchored = an;
        let raw = if an {
            t.offset_s
        } else if b.is_finite() {
            t.offset_s - b
        } else {
            0.0
        };
        let dead = if t.shift_ns == 0 {
            TIME_ALIGN_DEAD_S
        } else {
            TIME_ALIGN_DEAD_OFF_S
        };
        let used_s = t.shift_ns as f64 / NS_PER_S as f64;
        t.shift_ns = if t.samples < TIME_ALIGN_MIN_SAMPLES || raw.abs() < dead {
            0
        } else if t.shift_ns != 0 && (raw - used_s).abs() < TIME_ALIGN_HOLD_S {
            t.shift_ns
        } else {
            let steps = oa_ieee::round(raw * 16.0) as i64;
            steps
                .saturating_mul(TIME_ALIGN_QUANTUM_NS)
                .clamp(-max_ns, max_ns)
        };
    }
}

/// Once a bucket: the shifts in use follow the numbers, and the record of each track's last
/// radar is cut back to live tracks when it is full.
pub(super) fn new_bucket(f: &mut Fusion) {
    let Some(a) = f.time_align.as_mut() else {
        return;
    };
    settle(a);
    if a.last.len() >= a.last_max {
        let tracker = &f.tracker;
        a.last.retain(|k, _| tracker_has_key(tracker, *k));
    }
}

fn gain_of(t: &TimeAlign) -> f64 {
    (1.0 / (f64::from(t.samples) + TIME_ALIGN_FIRST_SAMPLES)).max(TIME_ALIGN_GAIN)
}

/// One sample: the plot of `radar`, carried as `m`, given to the track forecast as `row` at the
/// plot's stamp.
pub(super) fn note(f: &mut Fusion, radar: usize, row: &OutRow, m: &Measurement) {
    if f.time_align.is_none() {
        return;
    }
    let key = m.addr;
    let adsb_ns = fusion_last_adsb_ns(f, key);
    let r16 = u16::try_from(radar).unwrap_or(u16::MAX);
    // The association's forecast carries no velocity: the track's course is read from a full one.
    let full = tracker_predict_checked(&f.tracker, key, m.toa_ns).ok();
    let Some(a) = f.time_align.as_mut() else {
        return;
    };
    let other = a.last.get(&key).copied();
    let now = (r16, m.toa_ns, m.lat_e7, m.lon_e7);
    if let Some(slot) = a.last.get_mut(&key) {
        *slot = now;
    } else {
        let _ = a.last.insert(key, now);
    }
    let Some((full, _, _)) = full else { return };
    let (vx, vy) = (f64::from(full.vel_east_mps), f64::from(full.vel_north_mps));
    let speed2 = vx * vx + vy * vy;
    if !speed2.is_finite() || speed2 < TIME_ALIGN_MIN_SPEED_MPS * TIME_ALIGN_MIN_SPEED_MPS {
        return;
    }
    let ([x, y], _) = plot_offset(row, m);
    // Ahead of the forecast along the course: the position is that of a later time than the
    // stamp says. The plot was carried by the shift in use, so the sample is what is left.
    let left_s = (x * vx + y * vy) / speed2;
    if !left_s.is_finite() || left_s.abs() > TIME_ALIGN_CLIP_S {
        return;
    }
    let used = |t: &TimeAlign| t.shift_ns as f64 / NS_PER_S as f64;
    let Some(own) = a.radars.get(radar).copied() else {
        return;
    };
    if adsb_ns.is_some_and(|t| m.toa_ns.saturating_sub(t) <= TIME_ALIGN_ADSB_FRESH_NS) {
        // The track is at true time: the sample is the radar's own number.
        let seen = used(&own) + left_s;
        if let Some(t) = a.radars.get_mut(radar) {
            t.offset_s += gain_of(&own) * (seen - own.offset_s);
            t.offset_s = t.offset_s.clamp(-TIME_ALIGN_MAX_S, TIME_ALIGN_MAX_S);
            t.samples = t.samples.saturating_add(1);
            t.adsb_samples = t.adsb_samples.saturating_add(1);
        }
        return;
    }
    // Radars only: the difference from the radar whose plot the track took last, read from the
    // two plots themselves (the way from the earlier to this one along the course, over the speed,
    // less the time between their stamps). Reading each plot against the track instead under-reads
    // the difference, since the track is a blend of both radars.
    let Some((o16, their_ns, their_lat, their_lon)) = other else {
        return;
    };
    let o = usize::from(o16);
    let between_s = (m.toa_ns.saturating_sub(their_ns)) as f64 / NS_PER_S as f64;
    if o == radar || between_s <= 0.0 || between_s > TIME_ALIGN_PAIR_MAX_S {
        return;
    }
    let Some(their) = a.radars.get(o).copied() else {
        return;
    };
    let frame = frame_new(f64::from(their_lat) / 1.0e7, f64::from(their_lon) / 1.0e7);
    let (px, py) = project(
        &frame,
        f64::from(m.lat_e7) / 1.0e7,
        f64::from(m.lon_e7) / 1.0e7,
    );
    let pair_s = (px * vx + py * vy) / speed2 - between_s;
    if !pair_s.is_finite() || pair_s.abs() > TIME_ALIGN_CLIP_S {
        return;
    }
    let seen = pair_s + used(&own) - used(&their);
    let half = 0.5 * gain_of(&own) * (seen - (own.offset_s - their.offset_s));
    // Half to each, opposite ways: the sum of the two numbers is as it was. A number at the bound
    // takes nothing, and then neither does the other.
    let (mine, theirs) = (own.offset_s + half, their.offset_s - half);
    if mine.abs() > TIME_ALIGN_MAX_S || theirs.abs() > TIME_ALIGN_MAX_S {
        return;
    }
    if let Some(t) = a.radars.get_mut(radar) {
        t.offset_s = mine;
        t.samples = t.samples.saturating_add(1);
    }
    if let Some(t) = a.radars.get_mut(o) {
        t.offset_s = theirs;
        t.samples = t.samples.saturating_add(1);
    }
    let (ra, rb) = (root(&mut a.parent, radar), root(&mut a.parent, o));
    if ra != rb {
        if let Some(slot) = a.parent.get_mut(ra.max(rb)) {
            *slot = u16::try_from(ra.min(rb)).unwrap_or(u16::MAX);
        }
    }
}

#[cfg(test)]
#[path = "time_align_tests.rs"]
mod tests;
