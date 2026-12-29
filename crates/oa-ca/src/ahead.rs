//! The loss of a pair by the minima of the places it will be at (OA-CA-070). Core (pure).
//!
//! The minima now are those of where the two aircraft and their midpoint are (OA-CA-008). A pair is
//! in loss at a later time when it is under the larger of those and the minima of where the three
//! are predicted to be then. The prediction is walked in parts, each judged by the largest minima of
//! any place in it ([`largest_minima`]), so an area crossed inside a part is seen. That says only
//! where a loss can be: a part can have larger minima than any place on the path, as where two areas touch.
//! A loss is one by the minima of the places at a time ([`Pair::lost_at`]); a part without one at its
//! start is halved, down to [`PART_S`].

use oa_geo::aeqd::unproject;

use crate::area_hide::Motion;
use crate::cycle::{mid_lon, pair_moved_ft, predict_pair, track_ranges, vertical_bound};
use crate::solve::{
    aged_vertical_span, combine_spans, horizontal_span, meet, Prediction, Span, Vertical,
};
use crate::state::CaState;
use crate::stretch::{between, largest_minima, stretch_of, Knot, Stretch};
use crate::types::{
    CaConfig, CaTrack, CycleStats, COAST_V_ALLOWANCE_FT, FIVE_NM_M, F_COAST, F_UNCERTAIN,
    NO_RANGE_END,
};
use crate::volume::{
    largest_minima_at, lookup_work, rvsm_vertical, VolumeSet, ALL_VOLUMES, RVSM_FLOOR_FT,
};

/// A part of the look-ahead this long is not halved again, seconds: it has a loss when there is one at
/// either end. A loss is found at most this much too early, and one that begins and ends inside is not found.
const PART_S: f64 = 0.1;

/// How long after the start of a part's loss the places are looked up, seconds: the loss is what follows
/// that instant, and at it an aircraft can be at the last whole foot of a band it is leaving.
const INSTANT_S: f64 = 0.001;

/// How many parts are looked at before the walk stops halving. What is left is looked at every
/// [`STEP_S`].
const PARTS_MAX: u32 = 64;

/// The step after [`PARTS_MAX`], seconds: as [`PART_S`], for what is left.
const STEP_S: f64 = 0.5;

/// The most work the walks of a cycle may have done before a pair is not looked ahead for (OA-CA-070), in the
/// units of [`lookup_work`]. A pair begun is finished.
///
/// A unit takes at most 5.5 ns on the measuring runner, so this is under 0.19 s, and the last pair begun adds
/// at most three walks of 1.3 million units.
pub(crate) const WORK_MAX: u64 = 1 << 25;

/// The work of a place besides the areas: to find it from the chart, and its altitudes.
const PLACE_WORK: u64 = 32;

/// The altitudes of an aircraft whose altitude is unknown: any a volume's band can hold.
const ANY_ALTITUDE: (f64, f64) = (i32::MIN as f64, i32::MAX as f64);

/// A pair in the frame of its first track.
#[derive(Clone, Copy)]
pub(crate) struct Pair<'a> {
    pub(crate) st: &'a CaState,
    pub(crate) tracks: [&'a CaTrack; 2],
    pub(crate) motion: &'a Motion,
    pub(crate) vert: Option<&'a Vertical>,
    /// What the limits are over the minima: both 95 % radii, metres, and the coasting allowance, feet.
    pub(crate) allowance: (f64, f64),
}

/// [`Pair::allowance`] of two tracks.
pub(crate) fn allowance_of(tracks: [&CaTrack; 2]) -> (f64, f64) {
    tracks.iter().fold((0.0, 0.0), |(h_m, v_ft), o| {
        let coasts = o.flags & (F_COAST | F_UNCERTAIN) != 0;
        let added_ft = if coasts { COAST_V_ALLOWANCE_FT } else { 0.0 };
        (h_m + f64::from(o.r95_m), v_ft + added_ft)
    })
}

/// When the first of two tracks is out of the range in which it may have less than 5 NM, seconds from now;
/// `None` when neither will be.
fn range_ends_s(tracks: [&CaTrack; 2]) -> Option<f64> {
    let ends = tracks.iter().map(|o| o.range_ends_ds);
    let first = ends.filter(|ds| *ds != NO_RANGE_END).min()?;
    Some(f64::from(first) / 10.0)
}

/// The loss a pair is alerted for.
// A7.2: transient, one per pair evaluation; size guard waived.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Loss {
    pub(crate) p: Prediction,
    /// The minima it is a loss by.
    pub(crate) minima: (f64, f64),
    /// When the pair is lost by the minima of where it is now, if it is, and later than `p` says.
    pub(crate) present_loss_s: Option<f64>,
}

impl Pair<'_> {
    /// The first loss in the look-ahead: never later than by the minima `present`, those of where
    /// the pair is now. `widest` bounds its minima anywhere it can be ([`widest_in_reach`]).
    /// The walk is counted in `stats`.
    pub(crate) fn loss(
        &self,
        present: (f64, f64),
        widest: (f64, f64),
        stats: &mut CycleStats,
    ) -> Option<Loss> {
        let now = self.predict(present);
        let until_s = now.map_or(self.st.look_ahead_s, |p| p.ttl_s);
        let earlier = if present == widest {
            None
        } else {
            self.first_loss(present, widest, until_s, stats)
        };
        match earlier {
            Some((ttl_s, minima)) => self.predict(minima).map(|p| Loss {
                p: Prediction {
                    ttl_s,
                    now: false,
                    ..p
                },
                minima,
                present_loss_s: now.map(|p| p.ttl_s),
            }),
            None => now.map(|p| Loss {
                p,
                minima: present,
                present_loss_s: None,
            }),
        }
    }

    /// The losses with less than what the coasting or uncertain tracks add to the vertical limit: without
    /// it, and with that of one track when both add it.
    pub(crate) fn lesser_losses(
        &self,
        present: (f64, f64),
        widest: (f64, f64),
        stats: &mut CycleStats,
    ) -> [Option<Loss>; 2] {
        [0.0, COAST_V_ALLOWANCE_FT].map(|added_ft| {
            let lesser = Pair {
                allowance: (self.allowance.0, added_ft),
                ..*self
            };
            (self.allowance.1 > added_ft)
                .then(|| lesser.loss(present, widest, stats))
                .flatten()
        })
    }

    /// [`Pair::loss`] while the cycle has work left for later places, else the loss by `present`, whole: no pair
    /// is judged by half a walk. With it the bound to give [`Pair::lesser_losses`], and whether a later place
    /// that could count was left out. The pairs of a cycle come with the soonest that can be in loss first
    /// ([`crate::cycle::ca_cycle`]), so the work goes to those.
    pub(crate) fn loss_in_budget(
        &self,
        present: (f64, f64),
        widest: (f64, f64),
        stats: &mut CycleStats,
    ) -> (Option<Loss>, (f64, f64), bool) {
        let work = stats.ahead_work;
        if work >= self.st.ahead_work_max {
            let unlooked = self.has_ahead(present, widest);
            stats.not_looked_ahead += u64::from(unlooked);
            return (self.loss(present, present, stats), present, unlooked);
        }
        let loss = self.loss(present, widest, stats);
        stats.ahead_pairs += u64::from(stats.ahead_work > work);
        (loss, widest, false)
    }

    /// Whether the pair, or it with less added to its vertical limit, can be in loss by larger minima than
    /// `present`, before it is by those: whether [`Pair::loss`] or [`Pair::lesser_losses`] walks.
    pub(crate) fn has_ahead(&self, present: (f64, f64), widest: (f64, f64)) -> bool {
        let full_ft = self.allowance.1;
        present != widest
            && [full_ft, 0.0, COAST_V_ALLOWANCE_FT].iter().any(|added_ft| {
                let pair = Pair {
                    allowance: (self.allowance.0, *added_ft),
                    ..*self
                };
                let start = |minima| pair.span(minima).map(|s| s.lo);
                *added_ft <= full_ft
                    && start(widest)
                        .is_some_and(|lo| start(present).is_none_or(|by_present| lo < by_present))
            })
    }

    /// The first loss before `until_s` by the minima of its place, and those minima: `None` when none
    /// is before it. `until_s` is no later than the loss by `present`.
    fn first_loss(
        &self,
        present: (f64, f64),
        widest: (f64, f64),
        until_s: f64,
        stats: &mut CycleStats,
    ) -> Option<(f64, (f64, f64))> {
        let any = self.span(widest)?;
        let (mut from, end) = (any.lo, oa_math::min_f64(any.hi, until_s));
        let mut length = end - from;
        let mut parts = 0;
        let mut among = ALL_VOLUMES;
        let look = |among| 3 * (PLACE_WORK + lookup_work(&self.st.cfg, among));
        let mut work = look(among);
        while from < end {
            parts += 1;
            if parts > PARTS_MAX {
                stats.ahead_stepped += 1;
                let steps = oa_ieee::ceil((end - from) / STEP_S) as u64;
                stats.ahead_work += steps * work;
                return self.first_step_lost((from, end), among, present, widest);
            }
            stats.ahead_work += work;
            let to = oa_math::min_f64(from + length, end);
            let minima = self.minima_in((from, to), among, present, widest);
            let loss = if minima == present {
                None
            } else {
                self.span(minima)
                    .map(|s| (oa_math::max_f64(s.lo, from), oa_math::min_f64(s.hi, to)))
            };
            match loss.filter(|(lo, hi)| lo < hi) {
                None => {
                    from = to;
                    length *= 2.0;
                }
                Some((lo, hi)) => {
                    // Before `lo` there is no loss by the largest minima, so none by any place's.
                    if parts == 1 {
                        among = self.volumes_met(lo, end);
                        stats.ahead_work += work;
                        work = look(among);
                    }
                    let at_floor = length <= PART_S;
                    let first = oa_math::min_f64(lo + INSTANT_S, hi);
                    stats.ahead_work += work * if at_floor { 2 } else { 1 };
                    let lost = self.lost_at(first, among, present, widest);
                    let lost = lost
                        .or_else(|| at_floor.then(|| self.lost_at(to, among, present, widest))?);
                    if let Some(minima) = lost {
                        return Some((lo, minima));
                    }
                    if at_floor {
                        from = to;
                    } else {
                        from = lo;
                        length = oa_math::max_f64((hi - lo) / 2.0, PART_S);
                    }
                }
            }
        }
        None
    }

    /// The first loss of the times every [`STEP_S`] from `from` to before `end`, given as the time before
    /// it, so that it is not late.
    fn first_step_lost(
        &self,
        (from, end): (f64, f64),
        among: VolumeSet,
        present: (f64, f64),
        widest: (f64, f64),
    ) -> Option<(f64, (f64, f64))> {
        let mut before = from;
        let mut steps = 0u32;
        loop {
            let t = from + f64::from(steps) * STEP_S;
            if t >= end {
                return None;
            }
            if let Some(minima) = self.lost_at(t, among, present, widest) {
                return Some((before, minima));
            }
            before = t;
            steps += 1;
        }
    }

    /// The minima of the places the pair is at `t` seconds on, when they are over `present` and it is in
    /// loss by them then.
    fn lost_at(
        &self,
        t: f64,
        among: VolumeSet,
        present: (f64, f64),
        widest: (f64, f64),
    ) -> Option<(f64, f64)> {
        let minima = self.minima_at(t, among, present, widest)?;
        let span = (minima != present).then(|| self.span(minima)).flatten()?;
        (span.lo <= t && t < span.hi).then_some(minima)
    }

    /// The minima `t` seconds on, each by itself and none under `present`: those a cycle will look up when
    /// the pair is there (OA-CA-008), over every altitude an unknown rate can have brought it to, and 5 NM
    /// horizontally once a track is out of range for less. `None` where the chart does not reach.
    fn minima_at(
        &self,
        t: f64,
        among: VolumeSet,
        present: (f64, f64),
        widest: (f64, f64),
    ) -> Option<(f64, f64)> {
        let m = self.motion;
        let ((vix, viy), (vjx, vjy)) = m.velocities;
        let (x, y) = m.second;
        let a = unproject(&m.frame, vix * t, viy * t)?;
        let b = unproject(&m.frame, x + vjx * t, y + vjy * t)?;
        let middle = ((a.0 + b.0) / 2.0, mid_lon(a.1, b.1));
        let e7 = |deg: f64| oa_ieee::round(deg * 1.0e7) as i32;
        let limit_ft = widest.1 + self.allowance.1;
        let bands = altitudes(self.st, self.tracks, (t, t), limit_ft);
        let highest = [bands[0].1, bands[1].1];
        let places = [a, b, middle].into_iter().zip(bands);
        let least = self.raised(present, widest, t);
        let largest = places.fold(least, |(h, z), ((lat, lon), band)| {
            let known = Some(band).filter(|band| *band != ANY_ALTITUDE);
            let there = largest_minima_at(&self.st.cfg, among, (e7(lat), e7(lon)), known);
            (oa_math::max_f64(h, there.0), oa_math::max_f64(z, there.1))
        });
        Some((largest.0, self.rvsm(largest.1, highest)))
    }

    fn limits(&self, minima: (f64, f64)) -> (f64, f64) {
        (minima.0 + self.allowance.0, minima.1 + self.allowance.1)
    }

    fn relative(&self) -> ((f64, f64), (f64, f64)) {
        let ((vix, viy), (vjx, vjy)) = self.motion.velocities;
        (self.motion.second, (vjx - vix, vjy - viy))
    }

    fn vertical(&self, v_eff_ft: f64) -> Option<Vertical> {
        self.vert.map(|z| Vertical { v_eff_ft, ..*z })
    }

    fn predict(&self, minima: (f64, f64)) -> Option<Prediction> {
        let limits = self.limits(minima);
        let ([a, b], vert) = (self.tracks, self.vertical(limits.1));
        predict_pair(self.st, (a, b), self.relative(), limits, vert.as_ref())
    }

    fn span(&self, minima: (f64, f64)) -> Option<Span> {
        let limits = self.limits(minima);
        let ([a, b], vert) = (self.tracks, self.vertical(limits.1));
        loss_span(self.st, (a, b), self.relative(), limits, vert.as_ref())
    }

    /// The volumes that any of the three can be in from `from_s` to `to_s`, whatever its altitude is held
    /// against that of the other: every place then is in one of these or in none.
    fn volumes_met(&self, from_s: f64, to_s: f64) -> VolumeSet {
        let Some((stretches, edge_e7)) = self.stretches(from_s, to_s, f64::INFINITY) else {
            return ALL_VOLUMES;
        };
        stretches.iter().fold(0, |met, stretch| {
            met | largest_minima(&self.st.cfg, ALL_VOLUMES, stretch, edge_e7).1
        })
    }

    /// `present`, its horizontal part at least 5 NM when a track is out of range for less by `until_s`
    /// ([`range_ends_s`]).
    fn raised(&self, present: (f64, f64), widest: (f64, f64), until_s: f64) -> (f64, f64) {
        // `widest` is under 5 NM only with the development settings, which no range raises.
        let out_of_range = range_ends_s(self.tracks).is_some_and(|end_s| until_s >= end_s);
        let least = if out_of_range {
            oa_math::min_f64(FIVE_NM_M, widest.0)
        } else {
            0.0
        };
        (oa_math::max_f64(present.0, least), present.1)
    }

    /// The largest minima, each by itself and none under `present`, of any place either aircraft or
    /// their midpoint is at from `from_s` to `to_s`, all of them in `among` or in no volume; `widest`
    /// where the chart does not reach. The horizontal one is at least 5 NM once a track is out of range
    /// for less ([`range_ends_s`]).
    fn minima_in(
        &self,
        (from_s, to_s): (f64, f64),
        among: VolumeSet,
        present: (f64, f64),
        widest: (f64, f64),
    ) -> (f64, f64) {
        let Some((stretches, edge_e7)) = self.stretches(from_s, to_s, widest.1) else {
            return widest;
        };
        let least = self.raised(present, widest, to_s);
        let (h, v) = stretches.iter().fold(least, |(h, z), stretch| {
            let (there, _) = largest_minima(&self.st.cfg, among, stretch, edge_e7);
            (oa_math::max_f64(h, there.0), oa_math::max_f64(z, there.1))
        });
        let highest = [stretches[0].alt_ft.1, stretches[1].alt_ft.1];
        (h, self.rvsm(v, highest.map(|alt| alt as f64)))
    }

    /// [`rvsm_vertical`] of the pair, `highest` the highest altitudes it is predicted at, to which the age
    /// of each altitude is added here.
    fn rvsm(&self, v_ft: f64, highest: [f64; 2]) -> f64 {
        let [a, b] = self.tracks;
        if !(a.no_rvsm || b.no_rvsm) {
            return v_ft;
        }
        let moved = pair_moved_ft(self.st.cfg.vrate_bound_fpm, (a, b));
        rvsm_vertical(v_ft, true, [highest[0] + moved[0], highest[1] + moved[1]])
    }

    /// Where the two aircraft and their midpoint are from `from_s` to `to_s`, and by how much their
    /// paths can leave the box of its ends, 1e-7 degree.
    ///
    /// The altitudes are those of [`altitudes`]: a volume so far above or below the other aircraft that
    /// the two cannot be in loss there has no part in the minima.
    fn stretches(&self, from_s: f64, to_s: f64, widest_ft: f64) -> Option<([Stretch; 3], i64)> {
        let m = self.motion;
        let ((vix, viy), (vjx, vjy)) = m.velocities;
        let (x, y) = m.second;
        let at = |t: f64| {
            let a = unproject(&m.frame, vix * t, viy * t)?;
            let b = unproject(&m.frame, x + vjx * t, y + vjy * t)?;
            Some((a, b))
        };
        let ((a0, b0), (a1, b1)) = (at(from_s)?, at(to_s)?);
        let edge_e7 = bow_e7(
            [a0, b0, a1, b1].map(|p| p.0),
            oa_math::max_f64(vix * vix + viy * viy, vjx * vjx + vjy * vjy),
            to_s - from_s,
        )?;
        let limit_ft = widest_ft + self.allowance.1;
        let [a, b, mean] = altitudes(self.st, self.tracks, (from_s, to_s), limit_ft);
        let ends = |(p0, p1): ((f64, f64), (f64, f64)), z| (corners(p0, z), corners(p1, z));
        let ((a0, a1), (b0, b1)) = (ends((a0, a1), a), ends((b0, b1), b));
        let middle = |[a_lo, a_hi]: [Knot; 2], [b_lo, b_hi]: [Knot; 2]| {
            [between(a_lo, b_lo).0, between(a_hi, b_hi).1]
        };
        let over = |[p, q]: [Knot; 2], [r, s]: [Knot; 2]| stretch_of(&[p, q, r, s]);
        Some((
            [
                over(a0, a1),
                over(b0, b1),
                Stretch {
                    alt_ft: whole_feet(mean),
                    ..over(middle(a0, b0), middle(a1, b1))
                },
            ],
            edge_e7,
        ))
    }
}

/// The interval of loss of a pair at the effective limits `(h_eff, v_eff)`: the one [`predict_pair`]
/// takes the start of.
fn loss_span(
    st: &CaState,
    tracks: (&CaTrack, &CaTrack),
    ((x, y), (vx, vy)): ((f64, f64), (f64, f64)),
    (h_eff, v_eff): (f64, f64),
    vert: Option<&Vertical>,
) -> Option<Span> {
    let hs = horizontal_span(x, y, vx, vy, h_eff, st.look_ahead_s);
    match (vert, vertical_bound(st, tracks)) {
        (None, Some((dz, (lo, hi), moved))) => {
            let vs = aged_vertical_span(dz, lo, hi, moved, v_eff, st.look_ahead_s)?;
            meet(&hs?, &vs)
        }
        _ => combine_spans(hs, vert, st.look_ahead_s),
    }
}

/// The lowest floor and the highest ceiling of the volumes with a larger vertical minimum than the
/// default volume, feet; an empty range for none.
pub(crate) fn tall_band(cfg: &CaConfig) -> (f64, f64) {
    let volumes = cfg.volumes.iter().take(cfg.n_volumes);
    volumes.filter(|v| v.v_ft > cfg.default_volume.v_ft).fold(
        (f64::INFINITY, f64::NEG_INFINITY),
        |(low, high), v| {
            (
                oa_math::min_f64(low, f64::from(v.alt_lo_ft)),
                oa_math::max_f64(high, f64::from(v.alt_hi_ft)),
            )
        },
    )
}

/// Whether the pair can be held to [`RVSM_SEPARATION_FT`](crate::volume::RVSM_SEPARATION_FT)
/// within the look-ahead: one is not approved for RVSM, and both are or can come to be at
/// [`RVSM_FLOOR_FT`] or above, an unknown altitude counting as so and an aged one as moved up by its age. Only such a pair's widest minimum is
/// raised for it, so that no other pair costs more work.
pub(crate) fn rvsm_in_reach(st: &CaState, (a, b): (&CaTrack, &CaTrack)) -> bool {
    if !(a.no_rvsm || b.no_rvsm) {
        return false;
    }
    let unknown = track_ranges(st.cfg.vrate_bound_fpm, (a, b));
    let moved = pair_moved_ft(st.cfg.vrate_bound_fpm, (a, b));
    let below = |o: &CaTrack, range: (f64, f64), moved: f64| {
        let rate = f64::from(o.vrate_fpm);
        let up = if rate.is_finite() { rate } else { range.1 };
        let climb = oa_math::max_f64(up, 0.0) * st.look_ahead_s / 60.0;
        // A foot more for the whole feet a predicted altitude is rounded to.
        f64::from(o.alt_ft) + moved + climb + 1.0 < RVSM_FLOOR_FT
    };
    !(below(a, unknown.0, moved[0]) || below(b, unknown.1, moved[1]))
}

/// An upper bound on the minima of the pair at any place it can be at in the look-ahead: `widest`, or with
/// the vertical one of the default volume, at least `present_ft`, the one now, when no altitude between
/// the lowest and the highest the two can come to is in `tall` ([`tall_band`]). Every pair asks, so no
/// volume is read.
pub(crate) fn widest_in_reach(
    st: &CaState,
    (a, b): (&CaTrack, &CaTrack),
    present_ft: f64,
    tall: (f64, f64),
    widest: (f64, f64),
) -> (f64, f64) {
    if !(a.alt_ft.is_finite() && b.alt_ft.is_finite())
        || present_ft >= widest.1
        || rvsm_in_reach(st, (a, b))
    {
        return widest;
    }
    let unknown = track_ranges(st.cfg.vrate_bound_fpm, (a, b));
    let reach = |o: &CaTrack, range: (f64, f64)| {
        let rate = f64::from(o.vrate_fpm);
        let (down, up) = if rate.is_finite() {
            (rate, rate)
        } else {
            range
        };
        let alt = f64::from(o.alt_ft);
        let after = |rate: f64| alt + rate * st.look_ahead_s / 60.0;
        (
            oa_math::min_f64(alt, after(down)),
            oa_math::max_f64(alt, after(up)),
        )
    };
    let (a, b) = (reach(a, unknown.0), reach(b, unknown.1));
    // From the lower to the higher of the two, for their midpoint; a foot more for the whole feet a
    // band is laid on.
    let low = oa_math::min_f64(a.0, b.0) - 1.0;
    let high = oa_math::max_f64(a.1, b.1) + 1.0;
    if high >= tall.0 && low <= tall.1 {
        widest
    } else {
        (
            widest.0,
            oa_math::max_f64(present_ft, st.cfg.default_volume.v_ft),
        )
    }
}

/// The least and the greatest altitude, feet, of each aircraft and of their mean in the seconds `during` from now, of those
/// at which the pair can be in loss: `limit_ft` is the widest effective vertical limit.
///
/// Of an unknown rate the whole range is taken (OA-CA-064). An aircraft is not taken below sea level,
/// or below where it is now if that is lower: one that descends to land does not leave an area by its floor.
fn altitudes(
    st: &CaState,
    [a, b]: [&CaTrack; 2],
    during: (f64, f64),
    limit_ft: f64,
) -> [(f64, f64); 3] {
    let unknown = track_ranges(st.cfg.vrate_bound_fpm, (a, b));
    // The altitudes at both ends of the time, lowest and highest.
    let ends = |o: &CaTrack, unknown: (f64, f64)| {
        let known = f64::from(o.vrate_fpm);
        let (down, up) = if known.is_finite() {
            (known, known)
        } else {
            unknown
        };
        [during.0, during.1].map(|t| [down, up].map(|rate| f64::from(o.alt_ft) + rate * t / 60.0))
    };
    let [floor_a, floor_b] = [a, b].map(|o| oa_math::min_f64(f64::from(o.alt_ft), 0.0));
    let hull = |floor: f64, [[l0, h0], [l1, h1]]: [[f64; 2]; 2]| {
        let (low, high) = (oa_math::min_f64(l0, l1), oa_math::max_f64(h0, h1));
        (oa_math::max_f64(low, floor), oa_math::max_f64(high, floor))
    };
    let (ends_a, ends_b) = (ends(a, unknown.0), ends(b, unknown.1));
    let (all_a, all_b) = (hull(floor_a, ends_a), hull(floor_b, ends_b));
    if !(a.alt_ft.is_finite() && b.alt_ft.is_finite()) {
        // Nothing is out of reach, and the midpoint has no altitude either (OA-CA-008).
        let own = |o: &CaTrack, all| {
            if o.alt_ft.is_finite() {
                all
            } else {
                ANY_ALTITUDE
            }
        };
        return [own(a, all_a), own(b, all_b), ANY_ALTITUDE];
    }
    // What the age of an altitude may have moved it is in the test of the loss, so also here.
    let moved_ft = vertical_bound(st, (a, b)).map_or(0.0, |(_, _, moved)| moved);
    let reach = limit_ft + moved_ft;
    // With nothing in reach the pair is not in loss here: whatever minima are given do.
    let cut = |(lo, hi): (f64, f64), (low, high): (f64, f64)| {
        let (low, high) = (oa_math::max_f64(lo, low), oa_math::min_f64(hi, high));
        if low <= high {
            (low, high)
        } else {
            (lo, hi)
        }
    };
    let of_a = cut(all_a, (all_b.0 - reach, all_b.1 + reach));
    let of_b = cut(all_b, (all_a.0 - reach, all_a.1 + reach));
    // The mean is one of altitudes of the same time, so not of all of both ranges: at the ends of the
    // time it is lowest and highest, but where an aircraft is held at its floor it can be higher than
    // the mean of the two unheld.
    let mean = |[a, b]: [[f64; 2]; 2]| {
        let high = oa_math::max_f64(a[1], floor_a) + oa_math::max_f64(b[1], floor_b);
        ((a[0] + b[0]) / 2.0, high / 2.0)
    };
    let (m0, m1) = (mean([ends_a[0], ends_b[0]]), mean([ends_a[1], ends_b[1]]));
    let middle = cut(
        ((of_a.0 + of_b.0) / 2.0, (of_a.1 + of_b.1) / 2.0),
        (oa_math::min_f64(m0.0, m1.0), oa_math::max_f64(m0.1, m1.1)),
    );
    [of_a, of_b, middle]
}

/// A range of altitudes rounded outwards.
fn whole_feet((lo, hi): (f64, f64)) -> (i64, i64) {
    (oa_ieee::floor(lo) as i64, oa_ieee::ceil(hi) as i64)
}

/// The two corners of the box of a place, rounded outwards.
fn corners((lat, lon): (f64, f64), altitudes: (f64, f64)) -> [Knot; 2] {
    let (low, high) = whole_feet(altitudes);
    let place = [lat * 1.0e7, lon * 1.0e7];
    let [south, west] = place.map(|v| oa_ieee::floor(v) as i64);
    let [north, east] = place.map(|v| oa_ieee::ceil(v) as i64);
    [[south, west, low], [north, east, high]]
}

/// How far a straight path in the chart can leave the box of its ends, and of the ends of the other
/// path, 1e-7 degree of longitude, for a path flown at `speed2` (metres per second, squared) for
/// `length_s` between places of latitudes `lat_deg`. `None` near a pole, where a degree is too short.
///
/// A great circle of angle `s` leaves the line between its ends by at most `s^2 tan(lat) / 8` in
/// latitude and `s^2 tan(lat) / (4 cos(lat))` in longitude. The chart's own bend, for a pair within
/// the look-ahead's reach, is less than the tenth added to the tangent.
fn bow_e7(lat_deg: [f64; 4], speed2: f64, length_s: f64) -> Option<i64> {
    let lat = lat_deg
        .iter()
        .fold(0.0, |m, v| oa_math::max_f64(m, v.abs()));
    let (sin, cos) = oa_math::sin_cos(lat.to_radians());
    if cos < 0.1 {
        return None;
    }
    const EARTH_M: f64 = 6.35e6;
    let angle2 = speed2 * length_s * length_s / (EARTH_M * EARTH_M);
    let bow = angle2 * (sin / cos + 0.1) / (4.0 * cos);
    Some(oa_ieee::ceil(bow.to_degrees() * 1.0e7) as i64 + 1)
}
