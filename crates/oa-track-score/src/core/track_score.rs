//! Track scoring against true flight paths. Core (pure): a function of its arguments, the same
//! truth and the same track rows give the same scorecard, byte for byte.
//!
//! [`score_tracks`] takes the truth as [`TruthPoint`]s (aircraft id, time, position, altitude)
//! on a regular grid of scoring times and the tracker's published rows ([`TrackOutput`]) and
//! returns a [`Scorecard`]. It never reads which truth aircraft produced a plot, so it scores any
//! tracker: ADS-B only, radar only (anonymous returns) or fused. Truth and tracks are tied
//! together here and nowhere else; the scoring labels carried on plots stay unread.
//!
//! # Definitions
//!
//! Every metric below is a function of the scoring times, the set of times at which the truth
//! has a sample. All distances are on the WGS-84 azimuthal-equidistant plane centred on the truth
//! position (`oa_geo::aeqd`), so a horizontal error is the plane distance from the truth to the
//! track.
//!
//! * **Track state at a scoring time `t`.** A track is a key (the row's `addr`: an ICAO address
//!   or a radar handle). It is *alive* at `t` when it has a row at or before `t` no older than
//!   [`ScoreParams::stale_ns`]. Its state is that latest row advanced to `t` by its own velocity
//!   (`pos + v * dt`, `alt + vrate * dt`); a coasting row counts, as it is the published
//!   position. Rows without altitude have no altitude state.
//! * **Claim.** An alive track *claims* the nearest truth aircraft whose horizontal distance is
//!   at most [`ScoreParams::gate_m`] and, when both have an altitude, whose altitude differs by
//!   at most [`ScoreParams::gate_alt_ft`]. Distance ties go to the lower aircraft id. A track
//!   claims at most one aircraft per scoring time.
//! * **Primary track.** The nearest claimant of an aircraft at `t` (ties: lower key). The other
//!   claimants are its *duplicates* at `t`. An aircraft with a primary at `t` is *tracked* at `t`.
//! * **Position error.** At each scoring time, for each tracked aircraft, the horizontal distance
//!   (metres) and the absolute altitude difference (feet, where both have an altitude) between
//!   its primary track and the truth. Samples from all aircraft and times are pooled; p50, p95
//!   and p99 are by nearest rank (`ceil(p * n / 100)`-th smallest). Because only claimed pairs
//!   are measured the error is bounded by the gate: a track further than the gate is a drop and
//!   a false track, not a large error.
//! * **Time to first track.** For each aircraft, the time from its first truth sample to the
//!   first scoring time at which it is tracked, in seconds (percentiles over the aircraft that
//!   were ever tracked). An aircraft with truth samples and no primary at any time is counted in
//!   `never_tracked` and is not in the percentiles.
//! * **Track drop.** An aircraft's samples form a *life segment* while consecutive samples are
//!   at most [`ScoreParams::step_ns`] apart; a larger gap in the truth starts a new segment (the
//!   truth is absent there, so nothing can be dropped). In one segment, a drop is a stretch
//!   from one tracked time to the next tracked time (or, with no next one, to the segment's
//!   last sample) longer than `drop_scans * scan_ns`. A drop needs an earlier tracked time, so
//!   an aircraft that is never tracked has no drops and an aircraft not yet tracked at its start
//!   is a time-to-first-track matter. A run of several late scans is one drop.
//! * **False track.** A track that was alive at one or more scoring times and never claimed an
//!   aircraft at any of them. A track whose whole life falls between two scoring times is never
//!   examined and is counted in `unsampled_tracks` instead. A duplicate is not false: it
//!   claims a truth aircraft. Aircraft missing from the truth (a real flight without ADS-B) make
//!   a real track false by this definition; scoring against recorded truth says so.
//! * **Identity swap.** The sequence of aircraft a track claims, in time order, with unclaimed
//!   times skipped, is cut into runs of one aircraft; a run shorter than
//!   [`ScoreParams::swap_confirm`] times is flicker and is ignored. A swap is a change from one
//!   remaining run's aircraft to the next one's. Two tracks exchanging two aircraft are two
//!   swaps (one per track).
//! * **Duplicate tracks per aircraft.** For each aircraft, the largest number of duplicates it had
//!   at any one scoring time; `duplicate_tracks` is the sum over aircraft and
//!   `duplicates_per_aircraft` that sum over the aircraft that were ever tracked. Duplicates
//!   that follow one another (the track replaced after a drop) are not duplicates; only those
//!   alive together are.

use crate::core::esassp::{
    esassp_of, Detection, Esassp, GridPt, Inputs, TruthIdent, VICINITY_3NM_M,
};
use oa_geo::aeqd::{frame_new, project, unproject, Frame};
use oa_track::core::params::NS_PER_S;
use oa_track::core::types::{TrackOutput, O_HAS_ALT};
use std::collections::BTreeMap;

/// Metres per degree of latitude, rounded down: a latitude band of `gate / this` degrees holds
/// every point within `gate` metres.
const M_PER_DEG_LAT_MIN: f64 = 110_000.0;

/// Settings of a scoring run. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoreParams {
    /// Spacing of the truth's scoring times, ns; a larger gap in an aircraft's samples starts a
    /// new life segment.
    pub step_ns: i64,
    /// One radar scan (the slowest in use), ns; the unit of the drop limit.
    pub scan_ns: i64,
    /// Scans without a track after which an aircraft counts as dropped.
    pub drop_scans: u32,
    /// Horizontal gate of a claim, metres.
    pub gate_m: f64,
    /// Vertical gate of a claim, feet, applied when both have an altitude.
    pub gate_alt_ft: f64,
    /// A track with no row in this long is not alive, ns.
    pub stale_ns: i64,
    /// Scoring times a claim must last to be a run for the swap count.
    pub swap_confirm: u32,
    /// Scoring times in this long from the first truth time are not scored for ESASSP R2 and R3
    /// (a recording's start is not a system start); 0 scores everything.
    pub warmup_ns: i64,
}

/// The values a scorecard is quoted with. GUESS: one nautical mile and 500 ft, tighter than the
/// 3 NM en route separation and wider than the tracking error of any profile in
/// docs/BENCHMARKS.md 3.1; three 12 s scans; two scoring times to confirm a swap.
pub const DEFAULT_PARAMS: ScoreParams = ScoreParams {
    step_ns: 6 * NS_PER_S,
    scan_ns: 12 * NS_PER_S,
    drop_scans: 3,
    gate_m: 1_852.0,
    gate_alt_ft: 500.0,
    stale_ns: 5 * NS_PER_S,
    swap_confirm: 2,
    warmup_ns: 0,
};

/// One truth sample: aircraft `id` at `t_ns`. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TruthPoint {
    pub id: u32,
    pub t_ns: i64,
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Barometric altitude, feet; NaN when the truth has none.
    pub alt_ft: f64,
}

/// Count and nearest-rank percentiles of a set of values; all zero when `n` is 0.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pctl {
    pub n: u64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
}

/// Nearest-rank percentiles of `v` (sorted here).
pub fn percentiles(mut v: Vec<f64>) -> Pctl {
    v.retain(|x| !x.is_nan());
    if v.is_empty() {
        return Pctl::default();
    }
    v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    let at = |p: usize| {
        let k = (p * v.len()).div_ceil(100).clamp(1, v.len());
        v.get(k - 1).copied().unwrap_or(0.0)
    };
    Pctl {
        n: v.len() as u64,
        p50: at(50),
        p95: at(95),
        p99: at(99),
    }
}

/// The metrics of one run. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Scorecard {
    /// Aircraft with at least one truth sample.
    pub aircraft: u64,
    /// Aircraft tracked at least once.
    pub tracked: u64,
    /// Aircraft never tracked.
    pub never_tracked: u64,
    /// Distinct track keys in the rows.
    pub tracks: u64,
    /// Horizontal error, metres.
    pub horizontal_m: Pctl,
    /// Vertical error, feet.
    pub vertical_ft: Pctl,
    /// Time to first track, seconds.
    pub first_track_s: Pctl,
    pub drops: u64,
    pub false_tracks: u64,
    /// Tracks never examined because their life fell between two scoring times.
    pub unsampled_tracks: u64,
    pub swaps: u64,
    pub duplicate_tracks: u64,
    pub aircraft_with_duplicate: u64,
    pub duplicates_per_aircraft: f64,
    /// The ESASSP metrics, after the fields above.
    pub esassp: Esassp,
}

impl Scorecard {
    /// The scorecard as text, one metric per line under the title `name`.
    pub fn render(&self, name: &str) -> String {
        let p = |q: &Pctl, unit: &str| {
            format!(
                "p50 {:.1} p95 {:.1} p99 {:.1} {unit} (n {})",
                q.p50, q.p95, q.p99, q.n
            )
        };
        format!(
            "scorecard {name}\n  aircraft {} tracked {} never tracked {} tracks {}\n  \
             horizontal error {}\n  vertical error {}\n  time to first track {}\n  \
             track drops {}\n  false tracks {} (unsampled {})\n  identity swaps {}\n  \
             duplicate tracks {} on {} aircraft, {:.3} per tracked aircraft",
            self.aircraft,
            self.tracked,
            self.never_tracked,
            self.tracks,
            p(&self.horizontal_m, "m"),
            p(&self.vertical_ft, "ft"),
            p(&self.first_track_s, "s"),
            self.drops,
            self.false_tracks,
            self.unsampled_tracks,
            self.swaps,
            self.duplicate_tracks,
            self.aircraft_with_duplicate,
            self.duplicates_per_aircraft,
        ) + "\n"
            + &self.esassp.render(self.swaps, self.duplicate_tracks)
    }
}

/// A track's state at a scoring time.
#[derive(Clone, Copy)]
struct State {
    lat_deg: f64,
    lon_deg: f64,
    alt_ft: f64,
}

/// One claim of an aircraft by a track at one scoring time.
struct Claim {
    truth: usize,
    key: u32,
    dist_m: f64,
    dalt_ft: f64,
    /// Track minus truth, east and north, metres.
    err_e_m: f64,
    err_n_m: f64,
}

/// What the claims leave behind for the metrics, by track key.
#[derive(Default)]
struct Notes {
    /// Alive at some scoring time; true once it has claimed.
    alive_seen: BTreeMap<u32, bool>,
    /// The aircraft it claimed, in time order.
    hist: BTreeMap<u32, Vec<u32>>,
    /// Closest approach to any truth aircraft while alive and unclaiming, metres.
    near: BTreeMap<u32, f64>,
}

/// Per-aircraft running state.
#[derive(Default)]
struct Aircraft {
    first_t: i64,
    last_t: i64,
    first_tracked_t: Option<i64>,
    last_tracked_t: Option<i64>,
    max_dups: u64,
    seen: bool,
}

/// The rows of each key, as indices in time order.
fn rows_by_key(out: &TrackOutput) -> BTreeMap<u32, Vec<usize>> {
    let mut m: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, &k) in out.addr.iter().enumerate() {
        m.entry(k).or_default().push(i);
    }
    for v in m.values_mut() {
        v.sort_by_key(|&i| out.t_ns.get(i).copied().unwrap_or(0));
    }
    m
}

/// The state of the key's rows `ix` at `t`, or `None` when it is not alive.
fn state_at(out: &TrackOutput, ix: &[usize], t: i64, stale_ns: i64) -> Option<State> {
    let k = ix.partition_point(|&r| out.t_ns.get(r).is_some_and(|&rt| rt <= t));
    let r = *ix.get(k.checked_sub(1)?)?;
    let dt = t.saturating_sub(*out.t_ns.get(r)?);
    if dt > stale_ns {
        return None;
    }
    let (lat, lon) = (
        f64::from(*out.lat_e7.get(r)?) * 1e-7,
        f64::from(*out.lon_e7.get(r)?) * 1e-7,
    );
    let dts = dt as f64 / NS_PER_S as f64;
    let (ve, vn) = (
        f64::from(*out.vel_east_mps.get(r)?),
        f64::from(*out.vel_north_mps.get(r)?),
    );
    // A velocity that is not finite leaves the row where it is (`unproject` refuses it).
    let (lat_deg, lon_deg) =
        unproject(&frame_new(lat, lon), ve * dts, vn * dts).unwrap_or((lat, lon));
    let has_alt = out.flags.get(r).is_some_and(|f| f & O_HAS_ALT != 0);
    let alt = f64::from(*out.alt_ft.get(r)?);
    let vr = f64::from(out.vrate_fpm.get(r).copied().unwrap_or(f32::NAN));
    let alt_ft = if has_alt && alt.is_finite() {
        alt + if vr.is_finite() { vr / 60.0 * dts } else { 0.0 }
    } else {
        f64::NAN
    };
    Some(State {
        lat_deg,
        lon_deg,
        alt_ft,
    })
}

/// The swaps in one track's claim sequence (see the module docs).
fn count_swaps(claims: &[u32], confirm: u32) -> u64 {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &c in claims {
        match runs.last_mut() {
            Some((id, n)) if *id == c => *n += 1,
            _ => runs.push((c, 1)),
        }
    }
    let mut kept: Vec<u32> = Vec::new();
    for (id, n) in runs {
        if n >= confirm && kept.last() != Some(&id) {
            kept.push(id);
        }
    }
    kept.len().saturating_sub(1) as u64
}

/// Whether the truth point and the track state are within the vertical gate (or one has none).
fn alt_ok(truth_alt: f64, track_alt: f64, gate: f64) -> Option<f64> {
    if truth_alt.is_finite() && track_alt.is_finite() {
        let d = (truth_alt - track_alt).abs();
        (d <= gate).then_some(d)
    } else {
        Some(f64::NAN)
    }
}

/// The entries of `by_lat` (ascending latitude) that can lie within `gate_m` of latitude `lat`:
/// those within `gate_m / 110,000` degrees, which is under the true span of a degree, so no point
/// inside the gate is left out. A prefilter only: a wider window gives the same claims.
fn lat_window(by_lat: &[(f64, usize)], lat: f64, gate_m: f64) -> &[(f64, usize)] {
    let band = gate_m / M_PER_DEG_LAT_MIN;
    let lo = by_lat.partition_point(|&(l, _)| l < lat - band);
    let hi = by_lat.partition_point(|&(l, _)| l <= lat + band);
    by_lat.get(lo..hi).unwrap_or(&[])
}

/// The claims at one scoring time: every alive track against the truth points `group`.
fn claims_at(
    out: &TrackOutput,
    keys: &BTreeMap<u32, Vec<usize>>,
    group: &[TruthPoint],
    t: i64,
    p: &ScoreParams,
    notes: &mut Notes,
) -> Vec<Claim> {
    let Notes {
        alive_seen,
        hist,
        near,
    } = notes;
    let frames: Vec<Frame> = group
        .iter()
        .map(|g| frame_new(g.lat_deg, g.lon_deg))
        .collect();
    let mut by_lat: Vec<(f64, usize)> = group
        .iter()
        .enumerate()
        .map(|(i, g)| (g.lat_deg, i))
        .collect();
    by_lat.sort_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0).then(a.1.cmp(&b.1)));
    let mut claims = Vec::new();
    for (&key, ix) in keys {
        let Some(s) = state_at(out, ix, t, p.stale_ns) else {
            continue;
        };
        alive_seen.entry(key).or_insert(false);
        let mut best: Option<(f64, u32, usize, f64, f64, f64)> = None;
        for &(_, gi) in lat_window(&by_lat, s.lat_deg, p.gate_m) {
            let (Some(g), Some(f)) = (group.get(gi), frames.get(gi)) else {
                continue;
            };
            let (e, n) = project(f, s.lat_deg, s.lon_deg);
            let d = oa_ieee::sqrt(e * e + n * n);
            let Some(da) = alt_ok(g.alt_ft, s.alt_ft, p.gate_alt_ft) else {
                continue;
            };
            if d > p.gate_m {
                continue;
            }
            // The nearest, the lower id on equal distances.
            let nearer = best.is_none_or(|(bd, bid, _, _, _, _)| {
                oa_math::cmp_canon_f64(d, bd).then(g.id.cmp(&bid)).is_lt()
            });
            if nearer {
                best = Some((d, g.id, gi, da, e, n));
            }
        }
        if let Some((d, _, gi, da, ee, en)) = best {
            claims.push(Claim {
                truth: gi,
                key,
                dist_m: d,
                dalt_ft: da,
                err_e_m: ee,
                err_n_m: en,
            });
            alive_seen.insert(key, true);
            if let Some(g) = group.get(gi) {
                hist.entry(key).or_default().push(g.id);
            }
        } else {
            // No claim: its closest truth aircraft within the ESASSP vicinity (R20).
            let mut m = f64::INFINITY;
            for &(_, gi) in lat_window(&by_lat, s.lat_deg, VICINITY_3NM_M) {
                if let Some(f) = frames.get(gi) {
                    let (e, n) = project(f, s.lat_deg, s.lon_deg);
                    m = oa_math::min_f64(m, oa_ieee::sqrt(e * e + n * n));
                }
            }
            let slot = near.entry(key).or_insert(f64::INFINITY);
            *slot = oa_math::min_f64(*slot, m);
        }
    }
    claims
}

/// Scores the track rows of `out` against `truth` under `p`; see the module docs for every
/// definition. `truth` may be in any order.
pub fn score_tracks(truth: &[TruthPoint], out: &TrackOutput, p: &ScoreParams) -> Scorecard {
    score_tracks_ident(truth, &[], out, p)
}

/// [`score_tracks`] with the truth identities, which the identity metrics of the ESASSP block
/// need; with none they report nothing compared.
pub fn score_tracks_ident(
    truth: &[TruthPoint],
    idents: &[TruthIdent],
    out: &TrackOutput,
    p: &ScoreParams,
) -> Scorecard {
    score_tracks_cover(truth, idents, &[], out, p)
}

/// [`score_tracks_ident`] with the radar plots matched to truth ([`Detection`]), from which the
/// R2 cover and ceiling are made (ESASSP Ed 1.3 Vol 1 §4.2.2.1.1). With none, every scoring time
/// is inside the cover and no ceiling is printed.
pub fn score_tracks_cover(
    truth: &[TruthPoint],
    idents: &[TruthIdent],
    detections: &[Detection],
    out: &TrackOutput,
    p: &ScoreParams,
) -> Scorecard {
    let mut pts: Vec<TruthPoint> = truth.to_vec();
    pts.sort_by(|a, b| a.t_ns.cmp(&b.t_ns).then(a.id.cmp(&b.id)));
    let keys = rows_by_key(out);
    let drop_ns = i64::from(p.drop_scans).saturating_mul(p.scan_ns);
    let mut ac: BTreeMap<u32, Aircraft> = BTreeMap::new();
    let mut notes = Notes::default();
    let mut grid: Vec<GridPt> = Vec::new();
    let mut claimants: Vec<u32> = Vec::new();
    let (mut horiz, mut vert) = (Vec::new(), Vec::new());
    let mut drops = 0u64;
    for group in pts.chunk_by(|a, b| a.t_ns == b.t_ns) {
        let Some(t) = group.first().map(|g| g.t_ns) else {
            continue;
        };
        let mut claims = claims_at(out, &keys, group, t, p, &mut notes);
        claims.sort_by(|a, b| {
            a.truth
                .cmp(&b.truth)
                .then(oa_math::cmp_canon_f64(a.dist_m, b.dist_m))
                .then(a.key.cmp(&b.key))
        });
        let mut primary: BTreeMap<usize, (usize, u64)> = BTreeMap::new();
        for (ci, c) in claims.iter().enumerate() {
            let e = primary.entry(c.truth).or_insert((ci, 0));
            e.1 += 1;
        }
        for (gi, g) in group.iter().enumerate() {
            let a = ac.entry(g.id).or_default();
            let mut seg_start = !a.seen;
            if !a.seen {
                a.seen = true;
                a.first_t = t;
            } else if t.saturating_sub(a.last_t) > p.step_ns {
                // A hole in the truth: close the segment.
                if a.last_tracked_t
                    .is_some_and(|lt| a.last_t.saturating_sub(lt) > drop_ns)
                {
                    drops += 1;
                }
                a.last_tracked_t = None;
                seg_start = true;
            }
            a.last_t = t;
            let (mut gkey, mut gdist) = (None, f64::NAN);
            let (mut ge, mut gn) = (f64::NAN, f64::NAN);
            if let Some(&(ci, count)) = primary.get(&gi) {
                if let Some(c) = claims.get(ci) {
                    (gkey, gdist) = (Some(c.key), c.dist_m);
                    (ge, gn) = (c.err_e_m, c.err_n_m);
                }
                if let Some(c) = claims.get(ci) {
                    horiz.push(c.dist_m);
                    vert.push(c.dalt_ft);
                }
                if let Some(lt) = a.last_tracked_t {
                    if t.saturating_sub(lt) > drop_ns {
                        drops += 1;
                    }
                }
                a.last_tracked_t = Some(t);
                a.first_tracked_t.get_or_insert(t);
                a.max_dups = a.max_dups.max(count.saturating_sub(1));
            }
            let cl_lo = claimants.len();
            claimants.extend(claims.iter().filter(|c| c.truth == gi).map(|c| c.key));
            grid.push(GridPt {
                id: g.id,
                t_ns: t,
                key: gkey,
                dist_m: gdist,
                lat_deg: g.lat_deg,
                lon_deg: g.lon_deg,
                alt_ft: g.alt_ft,
                err_e_m: ge,
                err_n_m: gn,
                seg_start,
                cl_lo,
                cl_hi: claimants.len(),
            });
        }
    }
    let Notes {
        alive_seen,
        hist,
        near,
    } = notes;
    let mut card = Scorecard::default();
    let mut first_track = Vec::new();
    for a in ac.values() {
        if a.last_tracked_t
            .is_some_and(|lt| a.last_t.saturating_sub(lt) > drop_ns)
        {
            drops += 1;
        }
        card.aircraft += 1;
        match a.first_tracked_t {
            Some(ft) => {
                card.tracked += 1;
                first_track.push(ft.saturating_sub(a.first_t) as f64 / NS_PER_S as f64);
            }
            None => card.never_tracked += 1,
        }
        card.duplicate_tracks += a.max_dups;
        card.aircraft_with_duplicate += u64::from(a.max_dups > 0);
    }
    card.tracks = keys.len() as u64;
    card.unsampled_tracks = keys.keys().filter(|k| !alive_seen.contains_key(k)).count() as u64;
    card.false_tracks = alive_seen.values().filter(|&&claimed| !claimed).count() as u64;
    card.swaps = hist.values().map(|h| count_swaps(h, p.swap_confirm)).sum();
    card.drops = drops;
    card.horizontal_m = percentiles(horiz);
    card.vertical_ft = percentiles(vert);
    card.first_track_s = percentiles(first_track);
    if card.tracked > 0 {
        card.duplicates_per_aircraft = card.duplicate_tracks as f64 / card.tracked as f64;
    }
    let false_tracks: Vec<(u32, f64)> = alive_seen
        .iter()
        .filter(|&(_, &claimed)| !claimed)
        .map(|(&k, _)| (k, near.get(&k).copied().unwrap_or(f64::INFINITY)))
        .collect();
    let span_ns = match (pts.first(), pts.last()) {
        (Some(a), Some(b)) => b.t_ns.saturating_sub(a.t_ns),
        _ => 0,
    };
    card.esassp = esassp_of(&Inputs {
        grid: &grid,
        out,
        keys: &keys,
        idents,
        step_ns: p.step_ns,
        false_tracks: &false_tracks,
        span_ns,
        claimants: &claimants,
        detections,
        warm_end_ns: pts
            .first()
            .map_or(0, |f| f.t_ns.saturating_add(p.warmup_ns)),
    });
    card
}
