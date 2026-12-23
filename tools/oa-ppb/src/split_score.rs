//! Scores the two-aircraft flag of the radars-split detector (OA-TRK-431) on a capture: every
//! stretch of rows with the flag up is judged against the capture's ADS-B reports and STARS track
//! records, pairs are planted to measure what the flag finds, and tracks that lie on top of one
//! another are counted. Shell (B1, B3). The ADS-B reports are withheld from the tracker and are
//! the truth here; the report quotes no row and names no aircraft.
//!
//! **A planted pair.** One real aircraft seen by two radars is made into two aircraft, each seen
//! by one radar: the plots of the radar that has most of them are left where they are, the plots
//! of the radar with the next most are moved `sep_m` to the left of the aircraft's course (or
//! behind it along the course), and its plots of every other radar are taken out. The noise, the
//! biases and the time stamps are the recording's own. Left so, the two carry the recording's
//! one Mode 3/A code and height and no radar sees both, which is the hardest pair there is; a
//! [`PlantSpec`] gives them codes of their own ([`PlantCodes`]), a height difference, and the kept
//! radar a plot of each. **The tag** scored is `2AC?` whichever check raised it: the radars-split
//! flag or the code conflict (`SplitParams::tag`).
//!
//! **A track that changes aircraft.** A track whose applied plots are `hop_plots` or more of one
//! ADS-B aircraft and then as many of another has gone from the first to the second
//! ([`Hops`]). The radars-split flag cannot see that (every radar goes over together); the count
//! says how often it happens, whether the Mode 3/A code changed with it, and how many tracks of
//! one aircraft change code, which a rule on the code alone would flag as well.

use crate::plane::PlaneMap;
use crate::reader::{AdsReport, Calib, Capture, StarsRef};
use crate::run::{RunResult, TraceRow, ViewRow};
use crate::sites::SiteFit;
use oa_track::radar::{
    polar_of, polar_to_geodetic, radar_geom, RadarPlot, FT_M, NONE_ALT, NONE_CODE,
};
use oa_track::radar_split::{PairKind, PairView, SPLIT_RAISE_CHI2};
use oa_track::{TrackOutput, O_CODE_CONFLICT, O_RADARS_SPLIT};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

const NS: i64 = 1_000_000_000;
const EARTH_R_M: f64 = 6_371_008.8;
const NM_M: f64 = 1852.0;
/// The first radar-only key (`oa_track::fusion_params::KEY_RADAR_BASE`).
const KEY_RADAR_BASE: u32 = 0x4000_0000;
/// `oa_track::fusion::HOW_UNAPPLIED`.
const HOW_UNAPPLIED: u8 = 0x80;

/// Plots of each aircraft of a planted pair that one track has taken within `settled_ns` for the
/// pair to count as settled on it (`oa_track::radar_split::SPLIT_JOINT_PLOTS`).
pub const SETTLED_PLOTS: usize = 3;

/// The settings of a scoring. A7.2: cold.
#[derive(Debug, Clone, Copy)]
pub struct SplitParams {
    /// A plot is an aircraft's when it lies within this of the aircraft's ADS-B position at the
    /// plot's time, metres, and within `alt_gate_ft` of its altitude when both are known.
    pub plot_gate_m: f64,
    pub alt_gate_ft: i32,
    /// And no other aircraft lies within this much more, metres.
    pub plot_margin_m: f64,
    /// Plots of an aircraft a stretch needs before the aircraft counts as on the track.
    pub min_plots: usize,
    /// The plots judged are those applied from this long before the flag rose, ns.
    pub before_ns: i64,
    /// A second aircraft or STARS track is beside the track within this, metres.
    pub beside_m: f64,
    /// Two tracks lie on one another under this distance (metres) and altitude (feet) for
    /// `dup_s` seconds or more.
    pub dup_m: f64,
    pub dup_ft: f64,
    pub dup_s: i64,
    /// A row older than this no longer says where its track is, ns.
    pub stale_ns: i64,
    /// A track holds an aircraft of a planted pair while it has taken a plot of it within this,
    /// ns.
    pub holds_ns: i64,
    /// The flags that are the tag scored: a row with any of them carries it.
    pub tag: u16,
    /// A planted pair counts as one track after this many seconds of one track holding both.
    pub hidden_s: i64,
    /// A planted pair is settled on a track that took [`SETTLED_PLOTS`] plots of each aircraft
    /// within this, ns: three scans of a 12 s radar and a little.
    pub settled_ns: i64,
    /// Plots of one aircraft in a row (among those that are clearly an aircraft's) that make a
    /// run, and how long after a change of aircraft a flag counts as raised for it, ns.
    pub hop_plots: usize,
    pub hop_after_ns: i64,
}

pub const DEFAULT_SPLIT: SplitParams = SplitParams {
    plot_gate_m: 600.0,
    alt_gate_ft: 300,
    plot_margin_m: 400.0,
    min_plots: 3,
    before_ns: 100 * NS,
    beside_m: NM_M,
    dup_m: 300.0,
    dup_ft: 100.0,
    dup_s: 10,
    stale_ns: 15 * NS,
    holds_ns: 30 * NS,
    tag: O_RADARS_SPLIT | O_CODE_CONFLICT,
    hidden_s: 30,
    settled_ns: 40 * NS,
    hop_plots: 10,
    hop_after_ns: 60 * NS,
};

/// What a stretch of flagged rows sat on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Plots of two ADS-B aircraft at once: two aircraft on one track.
    TwoAircraft,
    /// One ADS-B aircraft, with another aircraft or STARS track within `beside_m`.
    OneBesideAnother,
    /// One ADS-B aircraft and nothing else near.
    OneAlone,
    /// No ADS-B aircraft; two or more STARS tracks within `beside_m`.
    NoAdsbTwoStars,
    /// No ADS-B aircraft; one STARS track within `beside_m`.
    NoAdsbOneStars,
    /// No ADS-B aircraft and no STARS track near.
    NoReference,
}

pub const CLASSES: [(Class, &str); 6] = [
    (Class::TwoAircraft, "two ADS-B aircraft on the track"),
    (
        Class::OneBesideAnother,
        "one ADS-B aircraft, another aircraft or STARS track within 1 NM",
    ),
    (
        Class::OneAlone,
        "one ADS-B aircraft, nothing else within 1 NM",
    ),
    (
        Class::NoAdsbTwoStars,
        "no ADS-B aircraft, two or more STARS tracks within 1 NM",
    ),
    (
        Class::NoAdsbOneStars,
        "no ADS-B aircraft, one STARS track within 1 NM",
    ),
    (
        Class::NoReference,
        "no ADS-B aircraft, no STARS track within 1 NM",
    ),
];

/// One stretch of rows of one key with the flag up. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Episode {
    pub key: u32,
    pub on_ns: i64,
    pub off_ns: i64,
    pub class: Class,
    /// Applied plots judged, and those of them with no height of their own.
    pub plots: usize,
    pub plots_no_height: usize,
    /// Radars with an applied plot among them.
    pub radars: usize,
    /// The flags of the tag that any row of the stretch carried.
    pub checks: u16,
}

/// What a planted pair came to, in seconds in which each of its two radars had given a plot of
/// it within `holds_ns`. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PairOutcome {
    pub both_s: i64,
    /// One track took plots of both aircraft, and of those seconds the ones with the flag up on
    /// such a track.
    pub one_track_s: i64,
    pub flagged_s: i64,
    /// Of the flagged seconds, those with the code conflict among the flags.
    pub code_flagged_s: i64,
    /// The longest run of seconds on one track with no tag.
    pub longest_silent_s: i64,
    /// Of the seconds of one track for both, those in which that track had taken
    /// [`SETTLED_PLOTS`] plots or more of each aircraft within `settled_ns` (the detector cannot
    /// judge a radar on fewer), and those of them with the flag up.
    pub settled_s: i64,
    pub settled_flagged_s: i64,
    /// Each aircraft's plots went to a track of its own.
    pub two_tracks_s: i64,
    /// One aircraft's plots went to a track and no track took the other's, and of those seconds
    /// the ones with the flag up on that track.
    pub untracked_s: i64,
    pub untracked_flagged_s: i64,
    /// Seconds from the first second of one track for both to the first of them with the flag.
    pub first_flag_s: Option<i64>,
    /// Over the seconds of one track for both: the plots of the kept and of the moved radar
    /// given within `holds_ns`, and those of them that track took.
    pub given: [u64; 2],
    pub taken: [u64; 2],
    /// The pair's kept and moved radars (sites of the capture), and the tracks that had given
    /// the calibration of those two radars a sample at the end of the run (`None` when the
    /// detector held no calibration for them).
    pub sites: (u8, u8),
    pub cal_tracks: Option<u16>,
    /// Of the seconds of one track for both, those in which no other track took a plot of
    /// either aircraft (the pair is one track and nothing else), and those of them with the
    /// flag up. In the rest each aircraft has a track and one of them took a plot of the other.
    pub merged_s: i64,
    pub merged_flagged_s: i64,
    /// The merged seconds with no flag, by what the detector had to judge the pair's two
    /// radars on ([`SILENCES`]), when the run kept the detector's views.
    pub silent: [i64; SILENCES.len()],
    /// The longest run of merged seconds with no flag in which the two radars could tell the
    /// two aircraft apart ([`Silence::tellable`]).
    pub longest_tellable_s: i64,
    /// The longest run of seconds in which one aircraft had no track.
    pub longest_untracked_s: i64,
    /// Of the merged seconds and of the seconds with one aircraft untracked, those after the
    /// pair first had a track for each aircraft (the rest are before either had one of its
    /// own, as when two aircraft come into view together), and the longest run of each.
    pub merged_after_two_s: i64,
    pub merged_after_two_silent_s: i64,
    pub untracked_after_two_s: i64,
    pub longest_untracked_after_two_s: i64,
    /// Over the merged seconds in which the pair's two radars were judged on one path: the
    /// offset the detector judged (less what the calibration expects) along the planted
    /// offset's direction, whole metres summed, and the seconds; with no tag, and with it.
    pub judged_along_m: [i64; 2],
    pub judged_n: [i64; 2],
    /// The merged seconds with no flag before the pair's first flagged second (all of them for
    /// a pair that never has one), and those after it: the tag came late, or went away while
    /// the pair was still one track.
    pub silent_before_s: i64,
    pub silent_after_s: i64,
    /// The merged seconds with no flag in which the detector's record did not hold both radars,
    /// and those in which it held too few plots of one, each by what the track had taken in
    /// `settled_ns` from the radar it had less of ([`THIN`]).
    pub thin: [[i64; THIN.len()]; 2],
    /// The merged seconds in which the pair's two radars were judged on one path, by the
    /// statistic the planted separation alone would give as a share of the pair's threshold
    /// ([`SHARES`]): the seconds, those with the statistic over the threshold, those with the
    /// flag up, and the thousandths of a second the statistic is over the threshold if the
    /// errors are what the detector takes them to be ([`over_odds`]).
    pub judged: [[i64; 4]; SHARES.len() + 1],
}

/// The upper ends of the classes of [`PairOutcome::judged`]; the last class is all above.
pub const SHARES: [f64; 6] = [0.5, 1.0, 1.5, 2.0, 3.0, 5.0];

/// The chance that a statistic of two degrees of freedom is over `limit` when the offset alone
/// would give `expected` and the errors are Gaussian with the covariance judged on (the
/// noncentral chi-square): the sum over k of Poisson(k; expected / 2) times the chance that a
/// central chi-square of 2 + 2k degrees is over the limit.
pub fn over_odds(expected: f64, limit: f64) -> f64 {
    if expected > 600.0 {
        return 1.0;
    }
    let (half, c) = (expected / 2.0, limit / 2.0);
    // The Poisson weight of k and the tail of the central one of 2 + 2k degrees, built up.
    let mut weight = (-half).exp();
    let mut term = (-c).exp();
    let mut tail = term;
    let mut sum = 0.0;
    for k in 1..400 {
        sum += weight * tail;
        weight *= half / f64::from(k);
        term *= c / f64::from(k);
        tail += term;
    }
    sum
}

/// What a track that holds both aircraft of a planted pair took, within `settled_ns`, from the
/// radar it took fewer plots with a height from. The detector notes only plots with a height of
/// their own, and judges a radar on [`SETTLED_PLOTS`] of them.
pub const THIN: [&str; 4] = [
    "none of that radar's plots on the track has a height",
    "1 or 2 have, and the radar gave no more with a height",
    "1 or 2 have, of 3 or more the radar gave",
    "3 or more have",
];

/// Why a pair on one track carried no flag in one second, from what the detector held of the
/// pair's two radars on that track. `expected` below is the statistic the planted separation
/// alone would give on the covariance the pair was judged on, as a share of the pair's own
/// threshold: under 1 the two radars' errors hide the separation, and that is the limit of the
/// measurement; at 1 or more they do not, and the silence is the detector's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silence {
    /// The run kept no views.
    NotKept,
    /// The detector's record of the track did not hold both radars.
    NoRecord,
    /// It held both, and one had too few plots in the pair's window to judge.
    Few,
    /// It held both with plots enough, and they lay on no path.
    NoPath,
    /// Each radar's plots lay on a path of their own and the two paths were alike.
    Paths,
    /// Judged; expected under a half.
    Hidden,
    /// Judged; expected from a half to 1.
    NearlyHidden,
    /// Judged; expected 1 to 2, and the statistic was over the threshold (the flag waits for
    /// three observations in a row).
    MarginalOver,
    /// Judged; expected 1 to 2, the statistic under the threshold.
    MarginalUnder,
    /// Judged; expected 2 or more, the statistic over the threshold.
    ClearOver,
    /// Judged; expected 2 or more, the statistic under the threshold.
    ClearUnder,
}

/// Every [`Silence`] with the words the report uses for it.
pub const SILENCES: [(Silence, &str); 11] = [
    (Silence::NotKept, "views not kept"),
    (Silence::NoRecord, "the record did not hold both radars"),
    (
        Silence::Few,
        "both radars held, too few plots of one to judge",
    ),
    (Silence::NoPath, "both radars held, their plots on no path"),
    (Silence::Paths, "two paths that are alike"),
    (
        Silence::Hidden,
        "judged, expected under 0.5 of the threshold",
    ),
    (Silence::NearlyHidden, "judged, expected 0.5 to 1"),
    (
        Silence::MarginalOver,
        "judged, expected 1 to 2, statistic over",
    ),
    (
        Silence::MarginalUnder,
        "judged, expected 1 to 2, statistic under",
    ),
    (
        Silence::ClearOver,
        "judged, expected 2 or more, statistic over",
    ),
    (
        Silence::ClearUnder,
        "judged, expected 2 or more, statistic under",
    ),
];

impl Silence {
    /// Whether the two radars could tell the planted separation: the pair was judged and the
    /// separation alone gives a statistic at or over the pair's threshold.
    pub fn tellable(self) -> bool {
        matches!(
            self,
            Silence::MarginalOver
                | Silence::MarginalUnder
                | Silence::ClearOver
                | Silence::ClearUnder
        )
    }
}

/// The statistic an offset of `sep_m` along the unit vector `u` (east, north) gives on the
/// covariance `[ee, en, nn]`; `None` when the covariance is not positive definite.
pub fn expected_stat(sep_m: f64, u: [f64; 2], c: [f64; 3]) -> Option<f64> {
    let det = c[0] * c[2] - c[1] * c[1];
    let ok = det.partial_cmp(&0.0) == Some(std::cmp::Ordering::Greater)
        && c[0].partial_cmp(&0.0) == Some(std::cmp::Ordering::Greater);
    ok.then(|| {
        sep_m * sep_m * (u[0] * u[0] * c[2] - 2.0 * u[0] * u[1] * c[1] + u[1] * u[1] * c[0]) / det
    })
}

/// The [`Silence`] of a second from the detector's view of the pair's radars on the track
/// (`None`: the record held no such pair), the planted separation and its direction.
pub fn silence_of(view: Option<&PairView>, sep_m: f64, u: Option<[f64; 2]>) -> Silence {
    let Some(v) = view else {
        return Silence::NoRecord;
    };
    match v.kind {
        PairKind::Few => return Silence::Few,
        PairKind::NoPath => return Silence::NoPath,
        PairKind::Paths => return Silence::Paths,
        PairKind::Joint => {}
    }
    let share = u
        .and_then(|u| expected_stat(sep_m, u, v.cov))
        .map_or(0.0, |e| e / v.limit);
    let over = v.chi2 > SPLIT_RAISE_CHI2;
    if share < 0.5 {
        Silence::Hidden
    } else if share < 1.0 {
        Silence::NearlyHidden
    } else if share < 2.0 {
        if over {
            Silence::MarginalOver
        } else {
            Silence::MarginalUnder
        }
    } else if over {
        Silence::ClearOver
    } else {
        Silence::ClearUnder
    }
}

/// One run of applied plots of one aircraft on one track. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub aircraft: u32,
    pub plots: usize,
    pub first_ns: i64,
    pub last_ns: i64,
    /// The first and the last Mode 3/A code among its plots ([`NONE_CODE`] when none had one),
    /// and the times the code differed from the one before it.
    pub code_first: u16,
    pub code_last: u16,
    pub code_changes: usize,
}

/// The tracks that went from one aircraft to another. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hops {
    /// Changes of aircraft, and the tracks with one or more.
    pub hops: usize,
    pub keys: usize,
    /// Changes at which both runs had a code and the codes differ, and at which they are the
    /// same.
    pub code_changed: usize,
    pub code_same: usize,
    /// Changes with the radars-split flag, and with the code-conflict flag, on a row of the
    /// track from the change to `hop_after_ns` after it.
    pub split_flagged: usize,
    pub code_flagged: usize,
    /// Changes by how far apart the two aircraft were when the track took its first plot of the
    /// second: under 500 m, from there to 1 NM, farther, and not known (one of them had no
    /// report then).
    pub apart: [usize; 4],
    /// Tracks of one aircraft alone (one run and no other), and those of them whose code
    /// changed.
    pub one_aircraft_keys: usize,
    pub one_aircraft_code_changed: usize,
}

/// The score of one run. A7.2: cold, one per run.
#[derive(Debug, Clone, Default)]
pub struct SplitReport {
    pub episodes: Vec<Episode>,
    /// Radar-only keys with a row, those that lived a minute or more, and the hours all of them
    /// lived (first row to last).
    pub radar_keys: usize,
    pub radar_keys_minute: usize,
    pub radar_key_hours: f64,
    /// Keys that ever carried the flag, and rows with it.
    pub flagged_keys: usize,
    pub flagged_rows: usize,
    /// Pairs of tracks that lay on one another for `dup_s` or more, and the seconds they did.
    pub dup_pairs: usize,
    pub dup_pair_s: i64,
    /// The planted pairs, by the planted aircraft's place in the list.
    pub planted: Vec<PairOutcome>,
    /// Flagged tracks that took no plot of a planted pair.
    pub flagged_unplanted: usize,
    /// Tracks that went from one aircraft to another.
    pub hops: Hops,
    /// Each second (pair, second) in which a planted pair was one track alone with no tag and
    /// the detector held too few plots of one of its radars, in order.
    pub few: Vec<(usize, i64)>,
}

fn dist_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dy = (b.0 - a.0).to_radians() * EARTH_R_M;
    let dx = (b.1 - a.1).to_radians() * EARTH_R_M * ((a.0 + b.0) / 2.0).to_radians().cos();
    dx.hypot(dy)
}

/// The ADS-B reports of one aircraft in time order.
struct Truth {
    pts: Vec<AdsReport>,
}

/// The aircraft by address, and for each second the aircraft that report in it.
pub struct TruthIndex {
    list: Vec<Truth>,
    by_sec: HashMap<i64, Vec<u32>>,
}

impl TruthIndex {
    pub fn new(ads: &[AdsReport]) -> Self {
        let mut by: BTreeMap<u32, Vec<AdsReport>> = BTreeMap::new();
        for a in ads {
            by.entry(a.icao).or_default().push(*a);
        }
        let mut list = Vec::new();
        let mut by_sec: HashMap<i64, Vec<u32>> = HashMap::new();
        for (_, mut pts) in by {
            pts.sort_by_key(|p| p.time_ns);
            let n = u32::try_from(list.len()).unwrap_or(u32::MAX);
            let mut last = i64::MIN;
            for p in &pts {
                let sec = p.time_ns.div_euclid(NS);
                if sec != last {
                    by_sec.entry(sec).or_default().push(n);
                    last = sec;
                }
            }
            list.push(Truth { pts });
        }
        TruthIndex { list, by_sec }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Aircraft `n` at `t`: latitude, longitude and altitude (feet or [`NONE_ALT`]), between its
    /// two reports about `t` when they are at most 12 s apart.
    pub fn at(&self, n: u32, t: i64) -> Option<(f64, f64, i32)> {
        let pts = &self.list.get(n as usize)?.pts;
        let k = pts.partition_point(|p| p.time_ns <= t);
        let a = pts.get(k.checked_sub(1)?)?;
        let Some(b) = pts.get(k) else {
            return (t - a.time_ns <= 2 * NS).then_some((a.lat_deg, a.lon_deg, a.alt_ft));
        };
        if b.time_ns - a.time_ns > 12 * NS {
            return None;
        }
        let f = (t - a.time_ns) as f64 / (b.time_ns - a.time_ns).max(1) as f64;
        Some((
            a.lat_deg + (b.lat_deg - a.lat_deg) * f,
            a.lon_deg + (b.lon_deg - a.lon_deg) * f,
            a.alt_ft,
        ))
    }

    /// The aircraft within `reach_m` of a position at `t`, nearest first, with their distances.
    pub fn near(&self, t: i64, pos: (f64, f64), reach_m: f64) -> Vec<(f64, u32)> {
        let sec = t.div_euclid(NS);
        let mut seen = BTreeSet::new();
        let mut v = Vec::new();
        for s in sec - 6..=sec + 6 {
            for &n in self.by_sec.get(&s).map_or(&[][..], Vec::as_slice) {
                if !seen.insert(n) {
                    continue;
                }
                if let Some((la, lo, _)) = self.at(n, t) {
                    let d = dist_m(pos, (la, lo));
                    if d <= reach_m {
                        v.push((d, n));
                    }
                }
            }
        }
        v.sort_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0).then(a.1.cmp(&b.1)));
        v
    }

    /// The aircraft a plot at `pos` and `alt_ft` at `t` is of, if it is clearly one.
    pub fn of_plot(&self, p: &SplitParams, t: i64, pos: (f64, f64), alt_ft: i32) -> Option<u32> {
        let fits = |n: u32| {
            self.at(n, t).is_some_and(|(_, _, a)| {
                alt_ft == NONE_ALT || a == NONE_ALT || (a - alt_ft).abs() <= p.alt_gate_ft
            })
        };
        let near: Vec<(f64, u32)> = self
            .near(t, pos, p.plot_gate_m + p.plot_margin_m)
            .into_iter()
            .filter(|(_, n)| fits(*n))
            .collect();
        let (d, n) = *near.first()?;
        let clear = near.get(1).is_none_or(|x| x.0 > d + p.plot_margin_m);
        (d <= p.plot_gate_m && clear).then_some(n)
    }
}

/// The plot of each label (its place in the capture's list): where STARS put it.
pub(crate) fn plot_pos(
    cap: &Capture,
    map: &PlaneMap,
    label: u32,
) -> Option<(i64, (f64, f64), i32, u8)> {
    let p = cap.plots.get(label as usize)?;
    if p.x_nm == 0.0 && p.y_nm == 0.0 {
        return None;
    }
    let pos = map.to_geodetic(f64::from(p.x_nm), f64::from(p.y_nm));
    Some((p.time_ns, pos, p.alt_ft, p.site))
}

/// The STARS track numbers with a point within `reach_m` of `pos` within 6 s of `t`.
pub(crate) fn stars_near(
    refs: &[StarsRef],
    t: i64,
    pos: (f64, f64),
    reach_m: f64,
) -> BTreeSet<u32> {
    let lo = refs.partition_point(|r| r.time_ns < t - 6 * NS);
    refs.get(lo..)
        .unwrap_or(&[])
        .iter()
        .take_while(|r| r.time_ns <= t + 6 * NS)
        .filter(|r| dist_m(pos, (r.lat_deg, r.lon_deg)) <= reach_m)
        .map(|r| r.track_no)
        .collect()
}

fn rows_by_key(out: &TrackOutput) -> BTreeMap<u32, Vec<usize>> {
    let mut m: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, k) in out.addr.iter().enumerate() {
        if *k >= KEY_RADAR_BASE {
            m.entry(*k).or_default().push(i);
        }
    }
    m
}

/// A row's place: latitude and longitude in degrees.
fn row_pos(out: &TrackOutput, r: usize) -> Option<(f64, f64)> {
    Some((
        f64::from(*out.lat_e7.get(r)?) / 1e7,
        f64::from(*out.lon_e7.get(r)?) / 1e7,
    ))
}

/// The stretches `(first row, last row)` of `rows` with the flag up.
fn stretches(out: &TrackOutput, rows: &[usize], tag: u16) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    for &r in rows {
        let up = out.flags.get(r).is_some_and(|f| f & tag != 0);
        open = match (open, up) {
            (Some((a, _)), true) => Some((a, r)),
            (None, true) => Some((r, r)),
            (Some(s), false) => {
                v.push(s);
                None
            }
            (None, false) => None,
        };
    }
    v.extend(open);
    v
}

/// Judges one stretch of the key `key` from row `first` to row `last`.
fn judge(
    (cap, map, truth): (&Capture, &PlaneMap, &TruthIndex),
    p: &SplitParams,
    applied: &[(i64, u32)],
    out: &TrackOutput,
    (key, first, last): (u32, usize, usize),
) -> Option<Episode> {
    let (on, off) = (*out.t_ns.get(first)?, *out.t_ns.get(last)?);
    let from = applied.partition_point(|x| x.0 < on - p.before_ns);
    let mut per: BTreeMap<u32, (usize, i64, i64)> = BTreeMap::new();
    let (mut plots, mut no_height) = (0usize, 0usize);
    let mut radars = BTreeSet::new();
    for &(t, label) in applied
        .get(from..)
        .unwrap_or(&[])
        .iter()
        .take_while(|x| x.0 <= off)
    {
        let Some((_, pos, alt, site)) = plot_pos(cap, map, label) else {
            continue;
        };
        plots += 1;
        no_height += usize::from(alt == NONE_ALT);
        radars.insert(site);
        if let Some(n) = truth.of_plot(p, t, pos, alt) {
            let e = per.entry(n).or_insert((0, t, t));
            *e = (e.0 + 1, e.1.min(t), e.2.max(t));
        }
    }
    let held: Vec<(u32, (usize, i64, i64))> = per
        .into_iter()
        .filter(|(_, v)| v.0 >= p.min_plots)
        .collect();
    let at = row_pos(out, first)?;
    let stars = stars_near(&cap.refs, on, at, p.beside_m).len();
    let together = held.iter().enumerate().any(|(i, (_, a))| {
        held.iter()
            .skip(i + 1)
            .any(|(_, b)| a.1.max(b.1) <= a.2.min(b.2))
    });
    let class = if together {
        Class::TwoAircraft
    } else if let Some((own, _)) = held.iter().max_by_key(|(n, v)| (v.0, u32::MAX - n)) {
        let others = truth
            .near(on, at, p.beside_m)
            .iter()
            .filter(|(_, n)| n != own)
            .count();
        if others > 0 || stars >= 2 {
            Class::OneBesideAnother
        } else {
            Class::OneAlone
        }
    } else {
        match stars {
            0 => Class::NoReference,
            1 => Class::NoAdsbOneStars,
            _ => Class::NoAdsbTwoStars,
        }
    };
    let checks = (first..=last)
        .filter(|r| out.addr.get(*r) == Some(&key))
        .filter_map(|r| out.flags.get(r))
        .fold(0, |all, f| all | (f & p.tag));
    Some(Episode {
        key,
        on_ns: on,
        off_ns: off,
        class,
        plots,
        plots_no_height: no_height,
        radars: radars.len(),
        checks,
    })
}

/// The runs of `seq`, a track's applied plots that are clearly an aircraft's in time order
/// (time, aircraft, Mode 3/A code): plots of one aircraft in a row, `min_plots` of them or more.
/// Shorter runs are left out, and two runs of one aircraft with only such between them are one.
pub fn runs_of(seq: &[(i64, u32, u16)], min_plots: usize) -> Vec<Run> {
    let mut raw: Vec<Run> = Vec::new();
    for &(t, aircraft, code) in seq {
        match raw.last_mut().filter(|r| r.aircraft == aircraft) {
            Some(r) => {
                r.plots += 1;
                r.last_ns = t;
                if code != NONE_CODE {
                    if r.code_first == NONE_CODE {
                        r.code_first = code;
                    } else if r.code_last != code {
                        r.code_changes += 1;
                    }
                    r.code_last = code;
                }
            }
            None => raw.push(Run {
                aircraft,
                plots: 1,
                first_ns: t,
                last_ns: t,
                code_first: code,
                code_last: code,
                code_changes: 0,
            }),
        }
    }
    let mut v: Vec<Run> = Vec::new();
    for r in raw.into_iter().filter(|r| r.plots >= min_plots) {
        match v.last_mut().filter(|l| l.aircraft == r.aircraft) {
            Some(l) => {
                let moved = l.code_last != NONE_CODE
                    && r.code_first != NONE_CODE
                    && l.code_last != r.code_first;
                l.code_changes += r.code_changes + usize::from(moved);
                l.plots += r.plots;
                l.last_ns = r.last_ns;
                if l.code_first == NONE_CODE {
                    l.code_first = r.code_first;
                }
                if r.code_last != NONE_CODE {
                    l.code_last = r.code_last;
                }
            }
            None => v.push(r),
        }
    }
    v
}

/// Counts the tracks that went from one aircraft to another ([`Hops`]): `applied` is each
/// track's applied plots (time, label) in time order.
fn hops(
    (cap, map, truth): (&Capture, &PlaneMap, &TruthIndex),
    p: &SplitParams,
    applied: &HashMap<u32, Vec<(i64, u32)>>,
    (out, by_key): (&TrackOutput, &BTreeMap<u32, Vec<usize>>),
) -> Hops {
    let mut h = Hops::default();
    let mut keys: Vec<&u32> = applied.keys().collect();
    keys.sort_unstable();
    for key in keys {
        let seq: Vec<(i64, u32, u16)> = applied
            .get(key)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|&(t, label)| {
                let (_, pos, alt, _) = plot_pos(cap, map, label)?;
                let code = cap.plots.get(label as usize)?.mode_a;
                Some((t, truth.of_plot(p, t, pos, alt)?, code))
            })
            .collect();
        let runs = runs_of(&seq, p.hop_plots);
        if let [one] = runs.as_slice() {
            h.one_aircraft_keys += 1;
            h.one_aircraft_code_changed += usize::from(one.code_changes > 0);
        }
        h.keys += usize::from(runs.len() > 1);
        for w in runs.windows(2) {
            let [a, b] = w else { continue };
            h.hops += 1;
            let both = a.code_last != NONE_CODE && b.code_first != NONE_CODE;
            h.code_changed += usize::from(both && a.code_last != b.code_first);
            h.code_same += usize::from(both && a.code_last == b.code_first);
            let up = |flag: u16| {
                by_key.get(key).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        out.t_ns
                            .get(*r)
                            .is_some_and(|t| *t >= b.first_ns && *t <= b.first_ns + p.hop_after_ns)
                            && out.flags.get(*r).is_some_and(|f| f & flag != 0)
                    })
                })
            };
            let gap = truth
                .at(a.aircraft, b.first_ns)
                .zip(truth.at(b.aircraft, b.first_ns))
                .map(|(x, y)| dist_m((x.0, x.1), (y.0, y.1)));
            let bucket = match gap {
                Some(d) if d < 500.0 => 0,
                Some(d) if d <= NM_M => 1,
                Some(_) => 2,
                None => 3,
            };
            if let Some(n) = h.apart.get_mut(bucket) {
                *n += 1;
            }
            h.split_flagged += usize::from(up(O_RADARS_SPLIT));
            h.code_flagged += usize::from(up(O_CODE_CONFLICT));
        }
    }
    h
}

/// Where each track is at each second: `(key, lat, lon, alt ft, flags)` from its newest row at
/// or before the second, moved on at its own velocity, while that row is not stale.
struct Seconds<'a> {
    out: &'a TrackOutput,
    keys: Vec<(u32, &'a [usize], usize)>,
    stale_ns: i64,
}

impl<'a> Seconds<'a> {
    fn new(out: &'a TrackOutput, by_key: &'a BTreeMap<u32, Vec<usize>>, stale_ns: i64) -> Self {
        Seconds {
            out,
            keys: by_key.iter().map(|(k, v)| (*k, v.as_slice(), 0)).collect(),
            stale_ns,
        }
    }

    /// The tracks alive at `t`; `t` must not go back between calls.
    fn at(&mut self, t: i64) -> Vec<(u32, f64, f64, f32, u16)> {
        let out = self.out;
        let mut v = Vec::new();
        for (key, rows, next) in &mut self.keys {
            while rows
                .get(*next)
                .and_then(|r| out.t_ns.get(*r))
                .is_some_and(|rt| *rt <= t)
            {
                *next += 1;
            }
            let Some(&r) = next.checked_sub(1).and_then(|i| rows.get(i)) else {
                continue;
            };
            let Some(&rt) = out.t_ns.get(r) else { continue };
            if t - rt > self.stale_ns {
                continue;
            }
            let (Some((la, lo)), Some(ve), Some(vn), Some(alt), Some(fl)) = (
                row_pos(out, r),
                out.vel_east_mps.get(r),
                out.vel_north_mps.get(r),
                out.alt_ft.get(r),
                out.flags.get(r),
            ) else {
                continue;
            };
            let dt = (t - rt) as f64 / 1e9;
            let lat = la + (f64::from(*vn) * dt / EARTH_R_M).to_degrees();
            let lon = lo + (f64::from(*ve) * dt / (EARTH_R_M * la.to_radians().cos())).to_degrees();
            v.push((*key, lat, lon, *alt, *fl));
        }
        v
    }
}

/// Counts the pairs of tracks that lie on one another: under `dup_m` and `dup_ft` apart, both
/// with an altitude, for `dup_s` seconds in a row or more. Returns the pairs and their seconds.
fn duplicates(
    out: &TrackOutput,
    by_key: &BTreeMap<u32, Vec<usize>>,
    p: &SplitParams,
    (first_ns, last_ns): (i64, i64),
) -> (usize, i64) {
    let mut secs = Seconds::new(out, by_key, p.stale_ns);
    let mut run: HashMap<(u32, u32), (i64, i64)> = HashMap::new();
    let mut found: BTreeMap<(u32, u32), i64> = BTreeMap::new();
    let cell = |la: f64, lo: f64| ((la / 0.01).floor() as i32, (lo / 0.01).floor() as i32);
    for sec in first_ns.div_euclid(NS)..=last_ns.div_euclid(NS) {
        let live = secs.at(sec * NS);
        let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, t) in live.iter().enumerate() {
            if t.4 & oa_track::O_HAS_ALT != 0 {
                grid.entry(cell(t.1, t.2)).or_default().push(i);
            }
        }
        for (i, a) in live.iter().enumerate() {
            if a.4 & oa_track::O_HAS_ALT == 0 {
                continue;
            }
            let (ca, cb) = cell(a.1, a.2);
            for di in -1..=1 {
                for dj in -1..=1 {
                    for &k in grid.get(&(ca + di, cb + dj)).map_or(&[][..], Vec::as_slice) {
                        let Some(b) = live.get(k).filter(|_| k > i) else {
                            continue;
                        };
                        let near = dist_m((a.1, a.2), (b.1, b.2)) < p.dup_m
                            && f64::from((a.3 - b.3).abs()) < p.dup_ft;
                        if !near {
                            continue;
                        }
                        let pair = (a.0.min(b.0), a.0.max(b.0));
                        let e = run.entry(pair).or_insert((sec, sec - 1));
                        // A second missed starts the run again.
                        if e.1 != sec - 1 {
                            e.0 = sec;
                        }
                        e.1 = sec;
                        // A run counts from its `dup_s`-th second, and then all of it.
                        let len = sec - e.0 + 1;
                        if len == p.dup_s {
                            *found.entry(pair).or_insert(0) += p.dup_s;
                        } else if len > p.dup_s {
                            *found.entry(pair).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }
    let total = found.values().sum();
    (found.len(), total)
}

/// The Mode 3/A codes the two aircraft of a planted pair carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlantCodes {
    /// Both the recording's one code, plot by plot.
    #[default]
    Recorded,
    /// Each a discrete code of its own.
    Own,
    /// The first a discrete code and the second 1200.
    OneVfr,
    /// Both 1200.
    BothVfr,
    /// The first a discrete code and the second none.
    OneNone,
}

/// How pairs are planted. A7.2: cold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlantSpec {
    /// The second aircraft is this far to the left of the first one's course, metres, or behind
    /// it along the course.
    pub sep_m: f64,
    pub along: bool,
    /// Every which eligible aircraft is planted, and the plots each of its two radars must have.
    pub every: usize,
    pub min_plots: usize,
    pub codes: PlantCodes,
    /// The second aircraft is this many feet above the first.
    pub dalt_ft: i32,
    /// The kept radar sees both aircraft (the moved radar still sees the second only).
    pub both_seen: bool,
}

/// The two codes of the planted pair in place `at` for `codes`: `None` leaves a plot its own.
/// Discrete codes are 2101 octal and up, two apart, never ending in 00; the second aircraft's
/// differs from the first's in its second digit.
pub fn plant_codes(codes: PlantCodes, at: usize) -> Option<(u16, u16)> {
    const VFR: u16 = 0o1200;
    let step = u16::try_from(at % 0o700).unwrap_or(0);
    // The last two digits run 01 to 77, so the code never ends in 00.
    let first = 0o2100 + 0o1000 * (step / 0o77 % 4) + 1 + step % 0o77;
    match codes {
        PlantCodes::Recorded => None,
        PlantCodes::Own => Some((first, first ^ 0o0400)),
        PlantCodes::OneVfr => Some((first, VFR)),
        PlantCodes::BothVfr => Some((VFR, VFR)),
        PlantCodes::OneNone => Some((first, NONE_CODE)),
    }
}

/// One planted pair: the aircraft (its place among the ADS-B aircraft), its two radars (sites of
/// the capture), and how the second aircraft's plots were made.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Planted {
    pub aircraft: u32,
    pub keep_site: u8,
    pub moved_site: u8,
    pub sep_m: f64,
    pub along: bool,
    /// The codes of the first and of the second aircraft, when they are not the recording's.
    pub codes: Option<(u16, u16)>,
    pub dalt_ft: i32,
}

/// The planted pairs of a run, and for each plot of one (by label) its pair and whether it is of
/// the radar that was moved, with its time.
#[derive(Debug, Clone, Default)]
pub struct PlantSet {
    pub pairs: Vec<Planted>,
    pub plots: HashMap<u32, (usize, bool, i64)>,
    /// The labels of those plots that carry no height of their own.
    pub no_height: BTreeSet<u32>,
    /// And of those that are primary returns in the recording: no beacon reply, so no code.
    pub primary: BTreeSet<u32>,
}

/// The plots of the capture as the tracker takes them, with pairs planted: every `every`-th
/// ADS-B aircraft that two radars each gave `min_plots` plots or more. See the module text.
pub fn plant(
    cap: &Capture,
    map: &PlaneMap,
    fits: &[SiteFit],
    p: &SplitParams,
    spec: &PlantSpec,
) -> (Vec<Vec<RadarPlot>>, PlantSet) {
    let PlantSpec {
        sep_m,
        along,
        every,
        min_plots,
        ..
    } = *spec;
    let truth = TruthIndex::new(&cap.ads);
    let ids: HashMap<u8, usize> = fits
        .iter()
        .enumerate()
        .filter_map(|(i, f)| Some((u8::try_from(f.site.sensor.checked_sub(1)?).ok()?, i)))
        .collect();
    // Each plot's aircraft, and each aircraft's plots per site.
    let mut of: Vec<Option<u32>> = Vec::with_capacity(cap.plots.len());
    let mut per: BTreeMap<u32, BTreeMap<u8, usize>> = BTreeMap::new();
    for n in 0..cap.plots.len() {
        let a = u32::try_from(n)
            .ok()
            .and_then(|l| plot_pos(cap, map, l))
            .and_then(|(t, pos, alt, _)| truth.of_plot(p, t, pos, alt));
        if let (Some(a), Some(pl)) = (a, cap.plots.get(n)) {
            *per.entry(a).or_default().entry(pl.site).or_insert(0) += 1;
        }
        of.push(a);
    }
    let mut planted: BTreeMap<u32, (usize, Planted)> = BTreeMap::new();
    let mut eligible = 0usize;
    for (a, sites) in &per {
        let mut by: Vec<(usize, u8)> = sites
            .iter()
            .filter(|(s, _)| ids.contains_key(s))
            .map(|(s, n)| (*n, *s))
            .collect();
        by.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
        let (Some(k), Some(m)) = (by.first(), by.get(1)) else {
            continue;
        };
        if m.0 < min_plots {
            continue;
        }
        eligible += 1;
        if eligible % every.max(1) == 0 {
            let pair = Planted {
                aircraft: *a,
                keep_site: k.1,
                moved_site: m.1,
                sep_m,
                along,
                codes: plant_codes(spec.codes, planted.len()),
                dalt_ft: spec.dalt_ft,
            };
            planted.insert(*a, (planted.len(), pair));
        }
    }
    let mut v: Vec<Vec<RadarPlot>> = vec![Vec::new(); fits.len()];
    let mut marks = HashMap::new();
    let mut no_height = BTreeSet::new();
    let mut primary = BTreeSet::new();
    for (n, pl) in cap.plots.iter().enumerate() {
        let Some(&i) = ids.get(&pl.site) else {
            continue;
        };
        let mut plot = pl.to_radar_plot(&Calib::default());
        plot.label = u32::try_from(n).unwrap_or(oa_track::NO_ADDR);
        let pair = of.get(n).copied().flatten().and_then(|a| planted.get(&a));
        if let Some((at, pair)) = pair {
            marks.insert(plot.label, (*at, pl.site == pair.moved_site, plot.time_ns));
            let second = fits.get(i).and_then(|f| move_plot(&truth, pair, &plot, f));
            if pl.site == pair.moved_site {
                match second {
                    Some(m) => plot = m,
                    None => {
                        marks.remove(&plot.label);
                        continue;
                    }
                }
            } else if pl.site != pair.keep_site {
                marks.remove(&plot.label);
                continue;
            } else {
                // A primary return has no beacon reply, so it carries no code.
                if let Some((first, _)) = pair.codes.filter(|_| !plot.primary_only) {
                    plot.mode_a = first;
                }
                // The kept radar's plot of the second aircraft, labelled past the capture's
                // plots so that it is no plot of the recording.
                let label = u32::try_from(cap.plots.len() + n).unwrap_or(oa_track::NO_ADDR);
                if let (true, Some(mut m), Some(list)) = (spec.both_seen, second, v.get_mut(i)) {
                    m.label = label;
                    marks.insert(label, (*at, true, m.time_ns));
                    list.push(m);
                }
            }
        }
        if marks.contains_key(&plot.label) && plot.alt_ft == NONE_ALT {
            no_height.insert(plot.label);
        }
        if marks.contains_key(&plot.label) && plot.primary_only {
            primary.insert(plot.label);
        }
        if let Some(list) = v.get_mut(i) {
            list.push(plot);
        }
    }
    for list in &mut v {
        list.sort_by_key(|p| p.time_ns);
    }
    let set = PlantSet {
        pairs: planted.into_values().map(|x| x.1).collect(),
        plots: marks,
        no_height,
        primary,
    };
    (v, set)
}

/// The plot moved by the pair's offset: to the left of the aircraft's course, or behind it.
fn move_plot(
    truth: &TruthIndex,
    pair: &Planted,
    plot: &RadarPlot,
    fit: &SiteFit,
) -> Option<RadarPlot> {
    let t = plot.time_ns;
    let (a, b) = (
        truth.at(pair.aircraft, t - 3 * NS)?,
        truth.at(pair.aircraft, t + 3 * NS)?,
    );
    let north = (b.0 - a.0).to_radians() * EARTH_R_M;
    let east = (b.1 - a.1).to_radians() * EARTH_R_M * a.0.to_radians().cos();
    let len = east.hypot(north);
    // A course under a metre long (or not a number) has no side to move the plot to.
    let moving = len.partial_cmp(&1.0) == Some(std::cmp::Ordering::Greater);
    if !moving || plot.alt_ft == NONE_ALT {
        return None;
    }
    let (ue, un) = (east / len, north / len);
    let (de, dn) = if pair.along {
        (-ue * pair.sep_m, -un * pair.sep_m)
    } else {
        (-un * pair.sep_m, ue * pair.sep_m)
    };
    let g = radar_geom(&fit.site);
    let h = f64::from(plot.alt_ft) * FT_M;
    let geo = polar_to_geodetic(&g, plot.range_m, plot.az_deg, h).ok()?;
    let lat = geo.lat_deg + (dn / EARTH_R_M).to_degrees();
    let lon = geo.lon_deg + (de / (EARTH_R_M * geo.lat_deg.to_radians().cos())).to_degrees();
    let alt_ft = plot.alt_ft + pair.dalt_ft;
    let (range_m, az_deg) = polar_of(&g, lat, lon, f64::from(alt_ft) * FT_M);
    Some(RadarPlot {
        range_m,
        az_deg,
        alt_ft,
        mode_a: pair
            .codes
            .filter(|_| !plot.primary_only)
            .map_or(plot.mode_a, |c| c.1),
        ..*plot
    })
}

/// The unit vector (east, north) from the first aircraft of a planted pair to the second at `t`.
fn offset_dir(truth: &TruthIndex, pair: &Planted, t: i64) -> Option<[f64; 2]> {
    let (a, b) = (
        truth.at(pair.aircraft, t - 3 * NS)?,
        truth.at(pair.aircraft, t + 3 * NS)?,
    );
    let north = (b.0 - a.0).to_radians() * EARTH_R_M;
    let east = (b.1 - a.1).to_radians() * EARTH_R_M * a.0.to_radians().cos();
    let len = east.hypot(north);
    if len.partial_cmp(&1.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let (ue, un) = (east / len, north / len);
    Some(if pair.along { [-ue, -un] } else { [-un, ue] })
}

/// Whether the track `key` carries the flag at `t`, by its newest row at or before it.
fn flag_at(
    out: &TrackOutput,
    by_key: &BTreeMap<u32, Vec<usize>>,
    (key, t): (u32, i64),
    tag: u16,
) -> bool {
    let Some(rows) = by_key.get(&key) else {
        return false;
    };
    let k = rows.partition_point(|r| out.t_ns.get(*r).is_some_and(|rt| *rt <= t));
    k.checked_sub(1)
        .and_then(|i| rows.get(i))
        .and_then(|r| out.flags.get(*r))
        .is_some_and(|f| f & tag != 0)
}

/// The keys in `taken` (time, key, of the moved radar) within `holds_ns` up to `t`, for the kept
/// radar's plots and the moved radar's.
fn holders(taken: &[(i64, u32, bool)], t: i64, holds_ns: i64) -> [BTreeSet<u32>; 2] {
    let lo = taken.partition_point(|x| x.0 <= t - holds_ns);
    let mut sets = [BTreeSet::new(), BTreeSet::new()];
    for &(_, key, moved) in taken
        .get(lo..)
        .unwrap_or(&[])
        .iter()
        .take_while(|x| x.0 <= t)
    {
        if let Some(s) = sets.get_mut(usize::from(moved)) {
            s.insert(key);
        }
    }
    sets
}

/// A row of the assignment log: time, key, the plot's label, radar ordinal and how.
type Assigned = (i64, u32, u32, u16, u8);

/// Counts one second in which a planted pair was one track alone: `view` is what the detector
/// had of the pair's two radars on it, `dir` the planted offset's direction, and the state is
/// whether the flag was up, whether the pair had had two tracks before, and whether the run
/// kept views. True when the second is silent where the two radars could tell.
fn merged_second(
    o: &mut PairOutcome,
    sep_m: f64,
    (view, dir): (Option<&PairView>, Option<[f64; 2]>),
    (flagged, had_two, kept_views): (bool, bool, bool),
) -> bool {
    o.merged_s += 1;
    o.merged_flagged_s += i64::from(flagged);
    o.merged_after_two_s += i64::from(had_two);
    o.merged_after_two_silent_s += i64::from(had_two && !flagged);
    if let (Some(v), Some(u)) = (view.filter(|v| v.kind == PairKind::Joint), dir) {
        if let Some(e) = expected_stat(sep_m, u, v.cov) {
            let share = e / v.limit;
            let class = SHARES.iter().take_while(|x| share >= **x).count();
            if let Some(row) = o.judged.get_mut(class) {
                row[0] += 1;
                row[1] += i64::from(v.chi2 > SPLIT_RAISE_CHI2);
                row[2] += i64::from(flagged);
                row[3] += (1000.0 * over_odds(e, v.limit)).round() as i64;
            }
        }
        // The view is of the lower site from the higher; the planted offset is of the moved
        // radar's aircraft from the kept radar's.
        let sign = if o.sites.1 < o.sites.0 { 1.0 } else { -1.0 };
        let along = sign * (v.resid[0] * u[0] + v.resid[1] * u[1]);
        let i = usize::from(flagged);
        if let (Some(m), Some(n)) = (o.judged_along_m.get_mut(i), o.judged_n.get_mut(i)) {
            *m += along.round() as i64;
            *n += 1;
        }
    }
    if flagged {
        return false;
    }
    if o.merged_flagged_s > 0 {
        o.silent_after_s += 1;
    } else {
        o.silent_before_s += 1;
    }
    let class = if kept_views {
        silence_of(view, sep_m, dir)
    } else {
        Silence::NotKept
    };
    let at = SILENCES.iter().position(|x| x.0 == class);
    if let Some(n) = at.and_then(|i| o.silent.get_mut(i)) {
        *n += 1;
    }
    class.tellable()
}

/// Plots of one planted pair: time, key and whether of the moved radar.
type PlotList = [(i64, u32, bool)];

/// The [`THIN`] class of the track `key` at `t`: the plots with a height (`tall`: time, key, of
/// the moved radar) it took within `span_ns` from the radar it took fewer from.
fn thin_class((tall, gave): (&PlotList, &PlotList), key: u32, t: i64, span_ns: i64) -> usize {
    let within = |x: &&(i64, u32, bool)| x.0 > t - span_ns && x.0 <= t;
    let had = |m: bool| {
        tall.iter()
            .filter(|x| x.1 == key && x.2 == m)
            .filter(within)
            .count()
    };
    let (kept, moved) = (had(false), had(true));
    let side = moved < kept;
    let given = gave.iter().filter(|x| x.2 == side).filter(within).count();
    match (kept.min(moved), given) {
        (0, _) => 0,
        (1 | 2, 0..=2) => 1,
        (1 | 2, _) => 2,
        _ => 3,
    }
}

/// What became of each planted pair, second by second.
fn planted_outcomes(
    p: &SplitParams,
    (out, assigned): (&TrackOutput, &[Assigned]),
    by_key: &BTreeMap<u32, Vec<usize>>,
    set: &PlantSet,
    (truth, views): (&TruthIndex, &[ViewRow]),
    few: &mut Vec<(usize, i64)>,
) -> Vec<PairOutcome> {
    // The views of each second and track: where they start in the list and how many.
    let mut at_view: HashMap<(i64, u32), (usize, usize)> = HashMap::new();
    for (i, v) in views.iter().enumerate() {
        at_view.entry((v.sec, v.key)).or_insert((i, 0)).1 += 1;
    }
    let view_of = |sec: i64, key: u32, sites: (u8, u8)| {
        let (from, n) = at_view.get(&(sec, key)).copied()?;
        let pair = (sites.0.min(sites.1), sites.0.max(sites.1));
        views
            .get(from..from + n)?
            .iter()
            .find(|v| v.sites == pair)
            .map(|v| &v.view)
    };
    let (given, taken, tall) = pair_plots(assigned, set);
    // The plots given that have a height of their own, by pair.
    let mut gave: PairPlots = vec![Vec::new(); set.pairs.len()];
    for (label, &(at, moved, t)) in &set.plots {
        if let Some(g) = gave.get_mut(at).filter(|_| !set.no_height.contains(label)) {
            g.push((t, 0, moved));
        }
    }
    let mut v = Vec::with_capacity(set.pairs.len());
    for (((given, taken), tall), gave) in given.iter().zip(&taken).zip(&tall).zip(&gave) {
        let mut o = PairOutcome::default();
        let mut silent = 0i64;
        let (mut tellable, mut untracked) = (0i64, 0i64);
        let mut had_two = false;
        let pair = set.pairs.get(v.len()).copied();
        if let Some(pair) = pair {
            o.sites = (pair.keep_site, pair.moved_site);
        }
        let mut first_one = None;
        let (Some(a), Some(b)) = (given.first(), given.last()) else {
            v.push(o);
            continue;
        };
        for sec in a.0.div_euclid(NS)..=b.0.div_euclid(NS) {
            let t = sec * NS;
            let seen = holders(given, t, p.holds_ns);
            if seen.iter().any(BTreeSet::is_empty) {
                continue;
            }
            o.both_s += 1;
            let [kept, moved] = holders(taken, t, p.holds_ns);
            let up_by = |keys: &mut dyn Iterator<Item = &u32>, tag: u16| {
                let mut any = false;
                for k in keys {
                    any |= flag_at(out, by_key, (*k, t), tag);
                }
                any
            };
            let up = |keys: &mut dyn Iterator<Item = &u32>| up_by(keys, p.tag);
            if kept.intersection(&moved).next().is_some() {
                o.one_track_s += 1;
                let lo = t - p.holds_ns;
                let within = |x: &&(i64, u32, bool)| x.0 > lo && x.0 <= t;
                for x in given.iter().filter(within) {
                    if let Some(n) = o.given.get_mut(usize::from(x.2)) {
                        *n += 1;
                    }
                }
                for x in taken.iter().filter(within) {
                    if kept.contains(&x.1) && moved.contains(&x.1) {
                        if let Some(n) = o.taken.get_mut(usize::from(x.2)) {
                            *n += 1;
                        }
                    }
                }
                let start = *first_one.get_or_insert(sec);
                let flagged = up(&mut kept.intersection(&moved));
                if flagged {
                    o.flagged_s += 1;
                    o.first_flag_s.get_or_insert(sec - start);
                }
                o.code_flagged_s +=
                    i64::from(up_by(&mut kept.intersection(&moved), O_CODE_CONFLICT));
                silent = if flagged { 0 } else { silent + 1 };
                o.longest_silent_s = o.longest_silent_s.max(silent);
                untracked = 0;
                let only = kept.union(&moved).count() == 1;
                let mut could = false;
                if let (true, Some(pair), Some(key)) = (only, pair, kept.iter().next()) {
                    let view = view_of(sec, *key, o.sites);
                    let dir = offset_dir(truth, &pair, t);
                    let kept_views = !views.is_empty();
                    let state = (flagged, had_two, kept_views);
                    could = merged_second(&mut o, pair.sep_m, (view, dir), state);
                    let row = match silence_of(view, pair.sep_m, dir) {
                        Silence::NoRecord => Some(0),
                        Silence::Few => Some(1),
                        _ => None,
                    }
                    .filter(|_| !flagged && kept_views);
                    if row == Some(1) {
                        few.push((v.len(), sec));
                    }
                    let col = thin_class((tall, gave), *key, t, p.settled_ns);
                    if let Some(n) = row.and_then(|r| o.thin.get_mut(r)?.get_mut(col)) {
                        *n += 1;
                    }
                }
                tellable = if could { tellable + 1 } else { 0 };
                o.longest_tellable_s = o.longest_tellable_s.max(tellable);
                let lately = |x: &&(i64, u32, bool)| x.0 > t - p.settled_ns && x.0 <= t;
                let settled = kept.intersection(&moved).any(|k| {
                    [false, true].iter().all(|m| {
                        taken
                            .iter()
                            .filter(lately)
                            .filter(|x| x.1 == *k && x.2 == *m)
                            .count()
                            >= SETTLED_PLOTS
                    })
                });
                if settled {
                    o.settled_s += 1;
                    o.settled_flagged_s += i64::from(flagged);
                }
            } else if !kept.is_empty() && !moved.is_empty() {
                silent = 0;
                (tellable, untracked) = (0, 0);
                had_two = true;
                o.two_tracks_s += 1;
            } else if !(kept.is_empty() && moved.is_empty()) {
                tellable = 0;
                untracked += 1;
                o.longest_untracked_s = o.longest_untracked_s.max(untracked);
                if had_two {
                    o.untracked_after_two_s += 1;
                    o.longest_untracked_after_two_s =
                        o.longest_untracked_after_two_s.max(untracked);
                }
                o.untracked_s += 1;
                o.untracked_flagged_s += i64::from(up(&mut kept.union(&moved)));
            }
        }
        v.push(o);
    }
    v
}

/// Scores a run: its flagged stretches, its duplicates, and its planted pairs if any.
pub fn score_split(
    cap: &Capture,
    map: &PlaneMap,
    res: &RunResult,
    p: &SplitParams,
    planted: &PlantSet,
) -> SplitReport {
    let truth = TruthIndex::new(&cap.ads);
    let out = &res.out;
    let by_key = rows_by_key(out);
    let mut applied: HashMap<u32, Vec<(i64, u32)>> = HashMap::new();
    for &(t, key, label, _, how) in &res.assigned {
        if how & HOW_UNAPPLIED == 0 && key >= KEY_RADAR_BASE {
            applied.entry(key).or_default().push((t, label));
        }
    }
    for v in applied.values_mut() {
        v.sort_unstable();
    }
    let mut rep = SplitReport {
        radar_keys: by_key.len(),
        ..SplitReport::default()
    };
    for (&key, rows) in &by_key {
        let life = match (rows.first(), rows.last()) {
            (Some(&a), Some(&b)) => out
                .t_ns
                .get(b)
                .zip(out.t_ns.get(a))
                .map_or(0, |(y, x)| y - x),
            _ => 0,
        };
        rep.radar_keys_minute += usize::from(life >= 60 * NS);
        rep.radar_key_hours += life as f64 / 3.6e12;
        let st = stretches(out, rows, p.tag);
        rep.flagged_keys += usize::from(!st.is_empty());
        rep.flagged_rows += rows
            .iter()
            .filter(|r| out.flags.get(**r).is_some_and(|f| f & p.tag != 0))
            .count();
        let plots = applied.get(&key).map_or(&[][..], Vec::as_slice);
        for (first, last) in st {
            rep.episodes
                .extend(judge((cap, map, &truth), p, plots, out, (key, first, last)));
        }
    }
    let span = (res.first_ns, res.last_ns);
    (rep.dup_pairs, rep.dup_pair_s) = duplicates(out, &by_key, p, span);
    rep.planted = planted_outcomes(
        p,
        (out, &res.assigned),
        &by_key,
        planted,
        (&truth, &res.views),
        &mut rep.few,
    );
    for o in &mut rep.planted {
        let (a, b) = (o.sites.0.min(o.sites.1), o.sites.0.max(o.sites.1));
        o.cal_tracks = res.cals.iter().find(|c| (c.0, c.1) == (a, b)).map(|c| c.2);
    }
    rep.hops = hops((cap, map, &truth), p, &applied, (out, &by_key));
    let took: BTreeSet<u32> = res
        .assigned
        .iter()
        .filter(|a| planted.plots.contains_key(&a.2))
        .map(|a| a.1)
        .collect();
    let flagged: BTreeSet<u32> = rep.episodes.iter().map(|e| e.key).collect();
    rep.flagged_unplanted = flagged.difference(&took).count();
    rep
}

/// The Mode 3/A code an aircraft reports nearest `t`, within 30 s; `None` when it reports none.
fn code_near(ads: &[AdsReport], icao: u32, t: i64) -> Option<u16> {
    ads.iter()
        .filter(|a| a.icao == icao && (a.time_ns - t).abs() <= 30 * NS && a.mode_a != NONE_CODE)
        .min_by_key(|a| (a.time_ns - t).abs())
        .map(|a| a.mode_a)
}

/// Where an aircraft is nearest `t`, within 12 s.
fn place_near(ads: &[AdsReport], icao: u32, t: i64) -> Option<(f64, f64)> {
    ads.iter()
        .filter(|a| a.icao == icao && (a.time_ns - t).abs() <= 12 * NS)
        .min_by_key(|a| (a.time_ns - t).abs())
        .map(|a| (a.lat_deg, a.lon_deg))
}

/// The strong swaps of the general score (`crate::score`: the track, the aircraft left and the
/// end of its run, the aircraft taken and the start of its run), each classed by the two
/// aircraft's own codes, how far apart they were when the track left the first, how far from
/// the capture's reference point, and whether the track carried the tag from then to
/// `hop_after_ns` after the second's run began. One line of counts and one line a swap; no
/// aircraft is named.
pub fn render_swaps(
    cap: &Capture,
    out: &TrackOutput,
    p: &SplitParams,
    swaps: &[(u32, u32, i64, u32, i64)],
    near_ns: i64,
) -> String {
    const VFR: u16 = 0o1200;
    let by_key = rows_by_key(out);
    let home = (cap.header.ref_lat_deg, cap.header.ref_lon_deg);
    let mut lines = Vec::new();
    let mut counts: BTreeMap<(bool, &str, bool), usize> = BTreeMap::new();
    for &(key, a0, end0, a1, start1) in swaps {
        let codes = (
            code_near(&cap.ads, a0, end0),
            code_near(&cap.ads, a1, start1),
        );
        let class = match codes {
            (Some(x), Some(y)) if x == VFR && y == VFR => "both 1200",
            (Some(x), Some(y)) if x == VFR || y == VFR => "one on 1200",
            (Some(x), Some(y)) if x == y => "one discrete code",
            (Some(_), Some(_)) => "codes of their own",
            _ => "a code not known",
        };
        let from = place_near(&cap.ads, a0, end0);
        let apart = from
            .zip(place_near(&cap.ads, a1, end0))
            .map(|(x, y)| dist_m(x, y));
        let range_nm = from.map(|x| dist_m(x, home) / NM_M);
        let tagged = by_key.get(&key).is_some_and(|rows| {
            rows.iter().any(|r| {
                let t = out.t_ns.get(*r).copied().unwrap_or(i64::MIN);
                t >= end0
                    && t <= start1 + p.hop_after_ns
                    && out.flags.get(*r).is_some_and(|f| f & p.tag != 0)
            })
        });
        let near = start1 - end0 <= near_ns;
        *counts.entry((near, class, tagged)).or_insert(0) += 1;
        lines.push(format!(
            "  swap: gap {} s, {class}, the two aircraft {} apart then, {} NM from the reference point, tag {}",
            (start1 - end0) / NS,
            apart.map_or("not both in view".to_owned(), |d| format!("{d:.0} m")),
            range_nm.map_or("?".to_owned(), |d| format!("{d:.0}")),
            if tagged { "up" } else { "not up" },
        ));
    }
    let mut s = format!("strong swaps {}:", swaps.len());
    for ((near, class, tagged), n) in &counts {
        let _ = write!(
            s,
            " {n} {} {class} {};",
            if *near { "short" } else { "long" },
            if *tagged { "tagged" } else { "silent" }
        );
    }
    s.push('\n');
    lines.sort();
    for l in lines {
        s.push_str(&l);
        s.push('\n');
    }
    s
}

/// The report as text: counts and seconds only.
pub fn render_split(name: &str, r: &SplitReport, p: &SplitParams) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{name}: radar-only tracks {} ({} of a minute or more, {:.2} track-hours); 2AC? (radars split) on {} tracks, {} rows, {} stretches",
        r.radar_keys, r.radar_keys_minute, r.radar_key_hours, r.flagged_keys, r.flagged_rows,
        r.episodes.len()
    );
    for (class, text) in CLASSES {
        let of: Vec<&Episode> = r.episodes.iter().filter(|e| e.class == class).collect();
        let keys: BTreeSet<u32> = of.iter().map(|e| e.key).collect();
        let secs: i64 = of.iter().map(|e| (e.off_ns - e.on_ns) / NS).sum();
        let no_height = of
            .iter()
            .filter(|e| e.plots > 0 && e.plots_no_height * 10 >= e.plots * 7)
            .count();
        let one_radar = of.iter().filter(|e| e.radars <= 1).count();
        let _ = writeln!(
            s,
            "  {text}: {} stretches on {} tracks, {secs} s (plots mostly without height {no_height}, one radar {one_radar})",
            of.len(),
            keys.len()
        );
    }
    let false_keys: BTreeSet<u32> = r
        .episodes
        .iter()
        .filter(|e| e.class != Class::TwoAircraft)
        .map(|e| e.key)
        .collect();
    let _ = writeln!(
        s,
        "  tracks flagged with no two ADS-B aircraft on them: {} of {} ({:.2} %), {:.3} per track-hour",
        false_keys.len(),
        r.radar_keys,
        100.0 * false_keys.len() as f64 / r.radar_keys.max(1) as f64,
        false_keys.len() as f64 / r.radar_key_hours.max(1e-9)
    );
    let mut lens: Vec<i64> = r
        .episodes
        .iter()
        .filter(|e| e.class != Class::TwoAircraft)
        .map(|e| (e.off_ns - e.on_ns) / NS)
        .collect();
    lens.sort_unstable();
    let by_code = r
        .episodes
        .iter()
        .filter(|e| e.class != Class::TwoAircraft && e.checks & O_CODE_CONFLICT != 0);
    let code_keys: BTreeSet<u32> = by_code.clone().map(|e| e.key).collect();
    let _ = writeln!(
        s,
        "  of those, with the code conflict among the flags: {} stretches on {} tracks",
        by_code.count(),
        code_keys.len()
    );
    let _ = writeln!(
        s,
        "  those stretches last: median {} s, longest {} s, {} of them 30 s or more",
        lens.get(lens.len() / 2).copied().unwrap_or(0),
        lens.last().copied().unwrap_or(0),
        lens.iter().filter(|l| **l >= 30).count()
    );
    let _ = writeln!(
        s,
        "  duplicate track pairs (under {:.0} m and {:.0} ft for {} s or more): {} pairs, {} s",
        p.dup_m, p.dup_ft, p.dup_s, r.dup_pairs, r.dup_pair_s
    );
    let h = &r.hops;
    let _ = writeln!(
        s,
        "  tracks that went from one aircraft to another ({} plots or more of each in turn): {} changes on {} tracks; the two aircraft were under 500 m apart at {}, up to 1 NM at {}, farther at {}, not known at {}; the code changed with it at {}, stayed at {}; 2AC? within {} s after on {}, code conflict on {}; tracks of one aircraft alone {}, with a code change {}",
        p.hop_plots,
        h.hops,
        h.keys,
        h.apart[0],
        h.apart[1],
        h.apart[2],
        h.apart[3],
        h.code_changed,
        h.code_same,
        p.hop_after_ns / NS,
        h.split_flagged,
        h.code_flagged,
        h.one_aircraft_keys,
        h.one_aircraft_code_changed
    );
    if !r.planted.is_empty() {
        render_planted(&mut s, r, p);
    }
    s
}

/// The planted pairs of a report: what became of them, in seconds.
fn render_planted(s: &mut String, r: &SplitReport, p: &SplitParams) {
    let sum = |f: &dyn Fn(&PairOutcome) -> i64| -> i64 { r.planted.iter().map(f).sum() };
    let both = sum(&|o| o.both_s).max(1);
    let pct = |n: i64, d: i64| 100.0 * n as f64 / d.max(1) as f64;
    let hidden: Vec<&PairOutcome> = r
        .planted
        .iter()
        .filter(|o| o.one_track_s >= p.hidden_s)
        .collect();
    let silent = hidden.iter().filter(|o| o.flagged_s == 0).count();
    let mut delays: Vec<i64> = hidden.iter().filter_map(|o| o.first_flag_s).collect();
    delays.sort_unstable();
    let (one, fl) = (sum(&|o| o.one_track_s), sum(&|o| o.flagged_s));
    let (un, unfl) = (sum(&|o| o.untracked_s), sum(&|o| o.untracked_flagged_s));
    let (st, stfl) = (sum(&|o| o.settled_s), sum(&|o| o.settled_flagged_s));
    let _ = writeln!(
        s,
        "  planted pairs {}, {both} s with both in view: two tracks {:.1} %, one track for both {:.1} % ({one} s, 2AC? up {:.1} %), one aircraft with no track {:.1} % ({un} s, 2AC? up {:.1} %)",
        r.planted.len(),
        pct(sum(&|o| o.two_tracks_s), both),
        pct(one, both),
        pct(fl, one),
        pct(un, both),
        pct(unfl, un),
    );
    let mut quiet: Vec<i64> = r.planted.iter().map(|o| o.longest_silent_s).collect();
    quiet.sort_unstable();
    let over = |n: i64| quiet.iter().filter(|x| **x > n).count();
    let _ = writeln!(
        s,
        "  the code conflict was among the flags for {:.1} % of the flagged seconds; the longest time a pair was on one track with no tag: median {} s, longest {} s, over 30 s for {} pairs, over 60 s for {}, over 120 s for {}",
        pct(sum(&|o| o.code_flagged_s), fl),
        quiet.get(quiet.len() / 2).copied().unwrap_or(0),
        quiet.last().copied().unwrap_or(0),
        over(30),
        over(60),
        over(120)
    );
    let _ = writeln!(
        s,
        "  of the seconds on one track, that track had taken {SETTLED_PLOTS} plots or more of each aircraft in the last {} s in {st} s, 2AC? up {:.1} %",
        p.settled_ns / NS,
        pct(stfl, st),
    );
    let _ = writeln!(
        s,
        "  pairs on one track for {} s or more: {}, never flagged {}; seconds from one track to the flag, median {}; flagged tracks that took no planted plot: {}",
        p.hidden_s,
        hidden.len(),
        silent,
        delays
            .get(delays.len() / 2)
            .map_or("none".to_owned(), ToString::to_string),
        r.flagged_unplanted
    );
    render_silences(s, r);
    render_each(s, r, p);
}

/// The unjudged silences by what the track had taken ([`THIN`]), and the judged seconds by
/// the planted separation's statistic against what the errors alone give ([`SHARES`]).
fn render_judged(s: &mut String, r: &SplitReport) {
    let sum = |f: &dyn Fn(&PairOutcome) -> i64| -> i64 { r.planted.iter().map(f).sum() };
    for (row, name) in [
        "the record did not hold both radars",
        "too few plots of one",
    ]
    .iter()
    .enumerate()
    {
        let parts: Vec<String> = THIN
            .iter()
            .enumerate()
            .map(|(col, words)| {
                let n = sum(&|o| {
                    o.thin
                        .get(row)
                        .and_then(|x| x.get(col))
                        .copied()
                        .unwrap_or(0)
                });
                format!("{words} {n}")
            })
            .collect();
        let _ = writeln!(s, "  of the seconds where {name}: {}", parts.join("; "));
    }
    let mut parts = Vec::new();
    for class in 0..=SHARES.len() {
        let n = |i: usize| {
            sum(&|o| {
                o.judged
                    .get(class)
                    .and_then(|x| x.get(i))
                    .copied()
                    .unwrap_or(0)
            })
        };
        let from = class.checked_sub(1).and_then(|c| SHARES.get(c)).copied();
        let name = match (from, SHARES.get(class)) {
            (None, Some(b)) => format!("under {b}"),
            (Some(a), Some(b)) => format!("{a} to {b}"),
            (Some(a), None) => format!("{a} or more"),
            (None, None) => String::new(),
        };
        parts.push(format!(
            "{name}: {} s, statistic over in {} (the errors alone give {}), tag up in {}",
            n(0),
            n(1),
            (n(3) + 500) / 1000,
            n(2)
        ));
    }
    let _ = writeln!(
        s,
        "  the seconds of one track alone judged on one path, by the planted separation's statistic as a share of the threshold: {}",
        parts.join("; ")
    );
}

/// The seconds a planted pair was one track alone, by what the detector had to judge.
fn render_silences(s: &mut String, r: &SplitReport) {
    let sum = |f: &dyn Fn(&PairOutcome) -> i64| -> i64 { r.planted.iter().map(f).sum() };
    let pct = |n: i64, d: i64| 100.0 * n as f64 / d.max(1) as f64;
    let one = sum(&|o| o.one_track_s);
    let (merged, mfl) = (sum(&|o| o.merged_s), sum(&|o| o.merged_flagged_s));
    let _ = writeln!(
        s,
        "  of the seconds on one track, no other track held a plot of either aircraft in {merged} s (2AC? up {:.1} %); in the other {} s each aircraft had a track and one took a plot of the other",
        pct(mfl, merged),
        one - merged,
    );
    let classes: Vec<String> = SILENCES
        .iter()
        .enumerate()
        .map(|(i, (_, words))| {
            format!(
                "{words} {}",
                sum(&|o| o.silent.get(i).copied().unwrap_or(0))
            )
        })
        .collect();
    let _ = writeln!(
        s,
        "  those {} s with no tag, by what the detector had of the pair's two radars: {}",
        merged - mfl,
        classes.join("; ")
    );
    render_judged(s, r);
    let could = |o: &PairOutcome| -> i64 {
        SILENCES
            .iter()
            .zip(o.silent.iter())
            .filter(|(c, _)| c.0.tellable())
            .map(|(_, n)| *n)
            .sum()
    };
    let mut tell: Vec<i64> = r.planted.iter().map(|o| o.longest_tellable_s).collect();
    tell.sort_unstable();
    let mut lost: Vec<i64> = r.planted.iter().map(|o| o.longest_untracked_s).collect();
    lost.sort_unstable();
    let above = |v: &[i64], n: i64| v.iter().filter(|x| **x > n).count();
    let _ = writeln!(
        s,
        "  silent where the two radars could tell (expected 1 or more): {} s on {} pairs, longest run {} s, over 15 s for {} pairs, over 30 s for {}; one aircraft with no track: longest run {} s, over 30 s for {} pairs, over 60 s for {}",
        sum(&could),
        r.planted.iter().filter(|o| could(o) > 0).count(),
        tell.last().copied().unwrap_or(0),
        above(&tell, 15),
        above(&tell, 30),
        lost.last().copied().unwrap_or(0),
        above(&lost, 30),
        above(&lost, 60),
    );
    let mean = |i: usize| {
        let n = sum(&|o| o.judged_n.get(i).copied().unwrap_or(0));
        let m = sum(&|o| o.judged_along_m.get(i).copied().unwrap_or(0));
        (n, m as f64 / n.max(1) as f64)
    };
    let ((n0, m0), (n1, m1)) = (mean(0), mean(1));
    let _ = writeln!(
        s,
        "  the offset the detector judged, along the planted one, mean over the judged seconds of one track alone: {m0:.0} m with no tag ({n0} s), {m1:.0} m with it ({n1} s)"
    );
    let never = |o: &PairOutcome| o.merged_s > 0 && o.merged_flagged_s == 0;
    let _ = writeln!(
        s,
        "  the seconds of one track alone with no tag: {} s on {} pairs never tagged, {} s before a pair's first tag, {} s after it",
        sum(&|o| if never(o) { o.silent_before_s } else { 0 }),
        r.planted.iter().filter(|o| never(o)).count(),
        sum(&|o| if never(o) { 0 } else { o.silent_before_s }),
        sum(&|o| o.silent_after_s),
    );
    let mut late: Vec<i64> = r
        .planted
        .iter()
        .map(|o| o.longest_untracked_after_two_s)
        .collect();
    late.sort_unstable();
    let _ = writeln!(
        s,
        "  after a pair first had a track for each aircraft: one track alone for both {} s ({} s with no tag), one aircraft with no track {} s, longest run {} s, over 30 s for {} pairs",
        sum(&|o| o.merged_after_two_s),
        sum(&|o| o.merged_after_two_silent_s),
        sum(&|o| o.untracked_after_two_s),
        late.last().copied().unwrap_or(0),
        above(&late, 30),
    );
    let mut rows: Vec<(i64, String)> = r
        .planted
        .iter()
        .filter(|o| o.merged_s > 0)
        .map(|o| {
            let n = |i: usize| o.silent.get(i).copied().unwrap_or(0);
            (
                o.merged_s,
                format!(
                    "{}/{}/{}/{}/{}/{}/{}/{}-{}",
                    o.merged_s,
                    o.merged_flagged_s,
                    n(5) + n(6),
                    could(o),
                    o.longest_tellable_s,
                    n(1) + n(2) + n(3),
                    n(4),
                    o.sites.0,
                    o.sites.1
                ),
            )
        })
        .collect();
    rows.sort_unstable_by(|a, b| b.cmp(a));
    let text: Vec<&str> = rows.iter().map(|x| x.1.as_str()).collect();
    let _ = writeln!(
        s,
        "  each pair that was one track alone (s so / s tagged / s the radars could not tell / s silent where they could / longest such run / s with nothing to judge / s on two like paths / the two radars): {}",
        text.join(" ")
    );
}

/// Each planted pair that was on one track for `hidden_s` or more.
fn render_each(s: &mut String, r: &SplitReport, p: &SplitParams) {
    let hidden: Vec<&PairOutcome> = r
        .planted
        .iter()
        .filter(|o| o.one_track_s >= p.hidden_s)
        .collect();
    // Per pair, longest on one track first: seconds on one track and seconds of them flagged.
    let share = |n: u64, d: u64| 100 * n / d.max(1);
    let mut each: Vec<(i64, i64, u64, u64, String)> = hidden
        .iter()
        .map(|o| {
            (
                o.one_track_s,
                o.flagged_s,
                share(o.taken[0], o.given[0]),
                share(o.taken[1], o.given[1]),
                format!(
                    "{}-{}/{}",
                    o.sites.0,
                    o.sites.1,
                    o.cal_tracks.map_or("none".to_owned(), |t| t.to_string())
                ),
            )
        })
        .collect();
    each.sort_unstable_by(|a, b| b.cmp(a));
    let text: Vec<String> = each
        .iter()
        .map(|(a, b, k, m, c)| format!("{a}/{b}/{k}/{m}/{c}"))
        .collect();
    let _ = writeln!(
        s,
        "  each (s on one track / s flagged / % of the kept radar's plots that track took / % of the moved radar's / the two radars / tracks that taught their calibration): {}",
        text.join(" ")
    );
}

/// A run of seconds in which one aircraft of a planted pair had no track: the pair, the first
/// and the last second, and whether the aircraft without one is the moved radar's.
type Untracked = (usize, i64, i64, bool);

/// The plots given of each planted pair, those a track took, and those of them with a height:
/// time, key (0 when given), and whether of the moved radar; each in time order.
type PairPlots = Vec<Vec<(i64, u32, bool)>>;

fn pair_plots(assigned: &[Assigned], set: &PlantSet) -> (PairPlots, PairPlots, PairPlots) {
    let mut given: PairPlots = vec![Vec::new(); set.pairs.len()];
    let mut taken = given.clone();
    // Of the plots taken, those with a height of their own.
    let mut tall = given.clone();
    for &(at, moved, t) in set.plots.values() {
        if let Some(g) = given.get_mut(at) {
            g.push((t, 0, moved));
        }
    }
    for &(t, key, label, _, how) in assigned {
        if how & HOW_UNAPPLIED != 0 {
            continue;
        }
        if let Some(&(at, moved, _)) = set.plots.get(&label) {
            if let Some(g) = taken.get_mut(at) {
                g.push((t, key, moved));
            }
            if let Some(g) = tall.get_mut(at).filter(|_| !set.no_height.contains(&label)) {
                g.push((t, key, moved));
            }
        }
    }
    for l in given
        .iter_mut()
        .chain(taken.iter_mut())
        .chain(tall.iter_mut())
    {
        l.sort_unstable();
    }
    (given, taken, tall)
}

/// Every run of `min_s` seconds or more in which both aircraft of a planted pair were in view
/// and a track held one of them only, longest first.
fn untracked_runs(
    p: &SplitParams,
    assigned: &[Assigned],
    set: &PlantSet,
    (min_s, periods): (i64, &HashMap<u8, i64>),
) -> (Vec<Untracked>, [i64; LONE.len()]) {
    let (given, taken, _) = pair_plots(assigned, set);
    // Each pair's plots by side: time and whether the plot has a height.
    let mut sides: Vec<[Vec<(i64, bool, bool)>; 2]> =
        vec![[Vec::new(), Vec::new()]; set.pairs.len()];
    for (label, &(at, moved, t)) in &set.plots {
        if let Some(l) = sides
            .get_mut(at)
            .and_then(|x| x.get_mut(usize::from(moved)))
        {
            l.push((
                t,
                !set.no_height.contains(label),
                set.primary.contains(label),
            ));
        }
    }
    let mut classes = [0i64; LONE.len()];
    let mut runs = Vec::new();
    for (at, (given, taken)) in given.iter().zip(&taken).enumerate() {
        let (Some(a), Some(b)) = (given.first(), given.last()) else {
            continue;
        };
        let mut open: Option<(i64, i64, bool)> = None;
        for sec in a.0.div_euclid(NS)..=b.0.div_euclid(NS) + 1 {
            let t = sec * NS;
            let seen = holders(given, t, p.holds_ns);
            let [kept, moved] = holders(taken, t, p.holds_ns);
            let lone = seen.iter().all(|s| !s.is_empty()) && (kept.is_empty() != moved.is_empty());
            if lone {
                let side = usize::from(moved.is_empty());
                let site = set.pairs.get(at).map(|x| [x.keep_site, x.moved_site]);
                let period = site
                    .and_then(|x| x.get(side).copied())
                    .and_then(|x| periods.get(&x).copied())
                    .unwrap_or(12 * NS);
                let (mut n, mut high, mut prim) = (0usize, 0usize, 0usize);
                let list = sides.get(at).and_then(|x| x.get(side));
                for x in list.map_or(&[][..], Vec::as_slice) {
                    if x.0 > t - 4 * period && x.0 <= t {
                        n += 1;
                        high += usize::from(x.1);
                        prim += usize::from(x.2);
                    }
                }
                let class = match (n, high) {
                    _ if n > 0 && prim == n => 0,
                    (_, 0) => 1,
                    (0..=2, _) => 2,
                    (_, 0..=2) => 3,
                    _ => 4,
                };
                if let Some(c) = classes.get_mut(class) {
                    *c += 1;
                }
            }
            match (lone, open) {
                (true, Some((from, _, side))) if side == moved.is_empty() => {
                    open = Some((from, sec, side));
                }
                (_, was) => {
                    if let Some((from, to, side)) = was.filter(|w| w.1 - w.0 + 1 >= min_s) {
                        runs.push((at, from, to, side));
                    }
                    open = lone.then_some((sec, sec, moved.is_empty()));
                }
            }
        }
    }
    runs.sort_by_key(|r| (r.1 - r.2, r.0, r.1));
    (runs, classes)
}

/// What the radar of the aircraft with no track gave of it in its last four scans, for each
/// second with one aircraft of a planted pair untracked. A track begins with three plots of one
/// radar in four of its scans, the first of them with a height.
const LONE: [&str; 5] = [
    "primary returns only",
    "no plot with a height",
    "a height, fewer than 3 plots",
    "3 plots or more, 1 or 2 with a height",
    "3 plots or more with a height",
];

/// Why no track took a plot of a planted pair, for [`render_untaken`].
const UNTAKEN: [&str; 8] = [
    "a primary return (no code, no height), given to no track",
    "a reply with no height, given to no track",
    "with a height, given to no track, its radar gave under 3 plots in 4 scans around it",
    "with a height, given to no track, 3 plots or more in 4 scans",
    "held: two tracks as near as each other",
    "given to a track that refused it as a jump",
    "put off or refused by the association",
    "no record of it",
];

/// Every plot of a planted pair that no track took, counted by why ([`UNTAKEN`]), from the
/// association's own record of each.
fn render_untaken(
    s: &mut String,
    res: &RunResult,
    set: &PlantSet,
    did: &HashMap<u32, Vec<&TraceRow>>,
    periods: &HashMap<u8, i64>,
) {
    let mut applied: BTreeSet<u32> = BTreeSet::new();
    let mut jumped: BTreeSet<u32> = BTreeSet::new();
    for &(_, _, label, _, how) in &res.assigned {
        if how & HOW_UNAPPLIED == 0 {
            applied.insert(label);
        } else {
            jumped.insert(label);
        }
    }
    // The times of each side's plots with a height, in order.
    let mut sides: HashMap<(usize, bool), Vec<i64>> = HashMap::new();
    for (label, &(at, moved, t)) in &set.plots {
        if !set.no_height.contains(label) {
            sides.entry((at, moved)).or_default().push(t);
        }
    }
    for l in sides.values_mut() {
        l.sort_unstable();
    }
    let mut counts = [0usize; UNTAKEN.len()];
    let mut total = 0usize;
    for (label, &(at, moved, t)) in &set.plots {
        total += 1;
        if applied.contains(label) {
            continue;
        }
        let last = did.get(label).and_then(|r| r.last()).map(|r| r.action);
        let site = set
            .pairs
            .get(at)
            .map(|x| if moved { x.moved_site } else { x.keep_site });
        let span = 4 * site
            .and_then(|x| periods.get(&x).copied())
            .unwrap_or(12 * NS);
        let near = |lo: i64, hi: i64| {
            sides
                .get(&(at, moved))
                .map_or(0, |l| l.iter().filter(|x| **x > lo && **x < hi).count())
        };
        let class = match last {
            _ if jumped.contains(label) => 5,
            Some(2) => 4,
            Some(4..=6) => 6,
            Some(3) if set.primary.contains(label) => 0,
            Some(3) if set.no_height.contains(label) => 1,
            Some(3) if near(t - span, t + 1).max(near(t - 1, t + span)) < 3 => 2,
            Some(3) => 3,
            _ => 7,
        };
        if let Some(c) = counts.get_mut(class) {
            *c += 1;
        }
    }
    let _ = writeln!(
        s,
        "plots of the planted pairs: {total}, of them no track took {}:",
        counts.iter().sum::<usize>()
    );
    for (name, n) in UNTAKEN.iter().zip(counts) {
        let _ = writeln!(s, "  {n} {name}");
    }
}

/// The statistic of every pair of radars judged on one path, on the tracks that took no plot of
/// a planted pair (one aircraft each, as far as the run knows), as the detector's own error
/// model scales it: if the model is right it is a chi-square of two degrees of freedom, whose
/// quantiles are printed beside. A model wider than the radars' real errors shows as quantiles
/// under those, and costs the detector the separations it could have told. Needs
/// [`crate::run::Tweaks::views`].
pub fn render_null(res: &RunResult, set: &PlantSet) -> String {
    let took: BTreeSet<u32> = res
        .assigned
        .iter()
        .filter(|a| set.plots.contains_key(&a.2))
        .map(|a| a.1)
        .collect();
    let mut s = String::new();
    for in_use in [true, false] {
        let mut raw: Vec<f64> = res
            .views
            .iter()
            .filter(|v| v.view.kind == PairKind::Joint && v.view.in_use == in_use)
            .filter(|v| !took.contains(&v.key))
            .map(|v| v.view.chi2 * v.view.limit / SPLIT_RAISE_CHI2)
            .collect();
        raw.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
        let q = |share: f64| {
            let at = (share * raw.len() as f64) as usize;
            raw.get(at.min(raw.len().saturating_sub(1)))
                .copied()
                .unwrap_or(0.0)
        };
        let over = raw.iter().filter(|x| **x > 13.8).count();
        let _ = writeln!(
            s,
            "statistic on tracks of one aircraft, pairs whose calibration is {}: {} track-seconds; median {:.2} (chi-square 1.39), 90 % {:.2} (4.61), 99 % {:.2} (9.21), 99.9 % {:.2} (13.82); over 13.8 in {} ({:.3} %, chi-square 0.100 %)",
            if in_use { "in use" } else { "not yet in use" },
            raw.len(),
            q(0.5),
            q(0.9),
            q(0.99),
            q(0.999),
            over,
            100.0 * over as f64 / raw.len().max(1) as f64,
        );
    }
    s
}

/// What the association's record and the assignment log say of each plot of the planted pairs.
struct PlotStory<'a> {
    set: &'a PlantSet,
    did: HashMap<u32, Vec<&'a TraceRow>>,
    logged: HashMap<u32, Vec<(u32, u8)>>,
}

impl<'a> PlotStory<'a> {
    fn new(res: &'a RunResult, set: &'a PlantSet) -> Self {
        let mut did: HashMap<u32, Vec<&TraceRow>> = HashMap::new();
        for row in res
            .trace
            .iter()
            .filter(|r| set.plots.contains_key(&r.label))
        {
            did.entry(row.label).or_default().push(row);
        }
        let mut logged: HashMap<u32, Vec<(u32, u8)>> = HashMap::new();
        for &(_, key, label, _, how) in &res.assigned {
            if set.plots.contains_key(&label) {
                logged.entry(label).or_default().push((key, how));
            }
        }
        PlotStory { set, did, logged }
    }

    /// The plots of the pair `at` from `lo_ns` (not included) to `hi_ns`: time, label, and
    /// whether of the moved radar, in time order.
    fn plots(&self, at: usize, lo_ns: i64, hi_ns: i64) -> Vec<(i64, u32, bool)> {
        let mut plots: Vec<(i64, u32, bool)> = self
            .set
            .plots
            .iter()
            .filter(|(_, v)| v.0 == at && v.2 > lo_ns && v.2 <= hi_ns)
            .map(|(label, v)| (v.2, *label, v.1))
            .collect();
        plots.sort_unstable();
        plots
    }

    /// One line a plot, its time from `zero_ns`; tracks are named in the order they appear.
    fn lines(&self, s: &mut String, plots: &[(i64, u32, bool)], zero_ns: i64) {
        let mut names: Vec<u32> = Vec::new();
        let mut name = |key: u32| {
            if key == u32::MAX {
                return "-".to_owned();
            }
            let i = names.iter().position(|k| *k == key).unwrap_or_else(|| {
                names.push(key);
                names.len() - 1
            });
            format!("T{i}")
        };
        for &(t, label, moved) in plots {
            let _ = write!(
                s,
                "  {:+8.1} s {}{}",
                (t - zero_ns) as f64 / 1e9,
                if moved { "moved" } else { "kept " },
                match (
                    self.set.primary.contains(&label),
                    self.set.no_height.contains(&label)
                ) {
                    (true, _) => " primary",
                    (false, true) => " no height",
                    _ => "",
                }
            );
            for r in self.did.get(&label).map_or(&[][..], Vec::as_slice) {
                let _ = write!(
                    s,
                    " | radar {} {:.1} km {} ft: {} {} cost {:.1}, next {} cost {:.1}{}{}{}",
                    r.radar,
                    r.range_m / 1000.0,
                    r.alt_ft,
                    action_name(r.action),
                    name(r.key),
                    r.cost,
                    name(r.other_key),
                    r.other_cost,
                    if r.ambiguous { ", ambiguous" } else { "" },
                    if r.forced { ", forced" } else { "" },
                    if r.incomplete { ", incomplete" } else { "" },
                );
            }
            for &(key, how) in self.logged.get(&label).map_or(&[][..], Vec::as_slice) {
                let _ = write!(
                    s,
                    " | log: {} how {}{}",
                    name(key),
                    how & !HOW_UNAPPLIED,
                    if how & HOW_UNAPPLIED != 0 {
                        " NOT applied"
                    } else {
                        ""
                    }
                );
            }
            s.push('\n');
        }
    }
}

/// The `full` longest stretches in which a planted pair was one track alone with no tag
/// because the detector held too few plots of one radar ([`SplitReport::few`]), plot by plot
/// from 50 s before each. Needs a run with [`crate::run::Tweaks::trace`] and views.
pub fn render_few(res: &RunResult, set: &PlantSet, few: &[(usize, i64)], full: usize) -> String {
    let mut runs: Vec<(i64, usize, i64)> = Vec::new();
    let mut open: Option<(usize, i64, i64)> = None;
    for &(at, sec) in few {
        open = match open {
            Some((a, from, to)) if a == at && sec == to + 1 => Some((a, from, sec)),
            was => {
                runs.extend(was.map(|(a, from, to)| (from - to, a, from)));
                Some((at, sec, sec))
            }
        };
    }
    runs.extend(open.map(|(a, from, to)| (from - to, a, from)));
    runs.sort_unstable();
    let story = PlotStory::new(res, set);
    let mut s = String::new();
    for &(neg, at, from) in runs.iter().take(full) {
        let sites = set
            .pairs
            .get(at)
            .map_or((0, 0), |x| (x.keep_site, x.moved_site));
        let _ = writeln!(
            s,
            "too few plots of one radar: pair {at} (kept site {}, moved site {}), {} s",
            sites.0,
            sites.1,
            1 - neg
        );
        let plots = story.plots(at, (from - 50) * NS, (from - neg + 1) * NS);
        story.lines(&mut s, &plots, from * NS);
    }
    s
}

/// The name of a forensics action.
fn action_name(a: u8) -> &'static str {
    match a {
        1 => "applied",
        2 => "held",
        3 => "unassigned",
        4 => "refused",
        5 => "mismatch",
        6 => "deferred",
        7 => "began a track",
        _ => "other",
    }
}

/// For each run of [`untracked_runs`]: what the association did with the plots of the aircraft
/// that had no track, counted by action, and for the `full` longest runs every plot of the
/// pair from `holds_ns` and a minute before the run to its end. Tracks are named by letters in
/// the order they appear; no key, code or aircraft is printed. Needs a run with
/// [`crate::run::Tweaks::trace`].
pub fn render_untracked(
    res: &RunResult,
    set: &PlantSet,
    p: &SplitParams,
    (min_s, full, fits): (i64, usize, &[SiteFit]),
) -> String {
    let mut s = String::new();
    let periods: HashMap<u8, i64> = fits
        .iter()
        .filter_map(|f| {
            let site = u8::try_from(f.site.sensor.checked_sub(1)?).ok()?;
            Some((site, f.site.period_ns))
        })
        .collect();
    let (runs, classes) = untracked_runs(p, &res.assigned, set, (min_s, &periods));
    let _ = write!(
        s,
        "seconds with one aircraft of a planted pair untracked, by what its radar gave of it in its last 4 scans:"
    );
    for (name, n) in LONE.iter().zip(classes) {
        let _ = write!(s, " {name} {n};");
    }
    let st = &res.stats;
    let _ = writeln!(
        s,
        "\ncandidates: started {}, joined {}, confirmed {}, expired {}, plots with no height that began none {}, unassigned plots {}",
        st.cand_started, st.cand_joined, st.cand_confirmed, st.cand_expired, st.cand_no_height, st.unassigned
    );
    let story = PlotStory::new(res, set);
    let (did, logged) = (&story.did, &story.logged);
    render_untaken(&mut s, res, set, did, &periods);
    let _ = writeln!(
        s,
        "one aircraft of a planted pair with no track for {min_s} s or more: {} runs",
        runs.len()
    );
    for (n, &(at, from, to, moved_missing)) in runs.iter().enumerate() {
        let sites = set
            .pairs
            .get(at)
            .map_or((0, 0), |x| (x.keep_site, x.moved_site));
        let lo = (from - 60) * NS - p.holds_ns;
        let plots = story.plots(at, lo, (to + 61) * NS);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for &(t, label, moved) in &plots {
            if moved != moved_missing || t <= from * NS - p.holds_ns || t > (to + 1) * NS {
                continue;
            }
            let what = match (did.get(&label), logged.get(&label)) {
                (_, Some(l)) if l.iter().any(|x| x.1 & HOW_UNAPPLIED != 0) => {
                    "given to a track, not applied".to_owned()
                }
                (Some(rows), _) => rows
                    .iter()
                    .map(|r| action_name(r.action))
                    .collect::<Vec<_>>()
                    .join(" then "),
                (None, Some(_)) => "in the assignment log only".to_owned(),
                (None, None) => "no record".to_owned(),
            };
            *counts.entry(what).or_insert(0) += 1;
        }
        let _ = writeln!(
            s,
            "run {}: pair {at} (kept site {}, moved site {}), {} s, the {} radar's aircraft has no track; its plots: {counts:?}",
            n + 1,
            sites.0,
            sites.1,
            to - from + 1,
            if moved_missing { "moved" } else { "kept" },
        );
        if n >= full {
            continue;
        }
        story.lines(&mut s, &plots, from * NS);
    }
    s
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;
    use oa_track::radar::NONE_CODE;
    use oa_track::O_HAS_ALT;

    const K1: u32 = KEY_RADAR_BASE + 1;
    const K2: u32 = KEY_RADAR_BASE + 2;

    fn ads(t_s: i64, icao: u32, lat: f64, lon: f64, alt: i32) -> AdsReport {
        AdsReport {
            time_ns: t_s * NS,
            icao,
            lat_deg: lat,
            lon_deg: lon,
            alt_ft: alt,
            mode_a: NONE_CODE,
        }
    }

    /// Rows `(second, key, lat, lon, alt ft, flags)`, with no velocity.
    fn output(rows: &[(i64, u32, f64, f64, f32, u16)]) -> TrackOutput {
        let mut out = TrackOutput::default();
        for &(t, key, lat, lon, alt, flags) in rows {
            out.t_ns.push(t * NS);
            out.addr.push(key);
            out.lat_e7.push((lat * 1e7).round() as i32);
            out.lon_e7.push((lon * 1e7).round() as i32);
            out.vel_east_mps.push(0.0);
            out.vel_north_mps.push(0.0);
            out.alt_ft.push(alt);
            out.flags.push(flags | O_HAS_ALT);
        }
        out
    }

    // REQ: OA-TRK-481
    #[test]
    fn an_aircraft_is_where_its_two_reports_about_a_time_put_it_and_nowhere_across_a_gap() {
        let truth = TruthIndex::new(&[
            ads(0, 7, 40.0, -80.0, 5000),
            ads(10, 7, 40.1, -80.2, 5000),
            ads(23, 7, 40.2, -80.4, 5000),
        ]);
        assert_eq!(truth.len(), 1);
        let (lat, lon, alt) = truth.at(0, 5 * NS).unwrap();
        assert!((lat - 40.05).abs() < 1e-12 && (lon + 80.1).abs() < 1e-12);
        assert_eq!(alt, 5000);
        // 13 s between reports is a gap; 12 s would not be.
        assert!(truth.at(0, 15 * NS).is_none());
        // Before the first report and more than 2 s after the last there is nothing.
        assert!(truth.at(0, -1).is_none());
        assert!(truth.at(0, 25 * NS).is_some());
        assert!(truth.at(0, 25 * NS + 1).is_none());
        assert!(truth.at(1, 5 * NS).is_none());
    }

    // REQ: OA-TRK-481
    #[test]
    fn a_plot_is_an_aircrafts_inside_600_m_and_300_ft_with_no_other_within_400_m_more() {
        let p = DEFAULT_SPLIT;
        // 0.001 degree of latitude is 111.2 m. Aircraft 0 at 40.0, aircraft 1 at 40.02 (2.2 km).
        let mut reports = Vec::new();
        for t in 0..=20 {
            reports.push(ads(t, 1, 40.0, -80.0, 5000));
            reports.push(ads(t, 2, 40.02, -80.0, 5000));
            reports.push(ads(t, 3, 40.5, -80.0, 9000));
            reports.push(ads(t, 4, 40.5, -80.0, 9500));
        }
        let truth = TruthIndex::new(&reports);
        let of = |lat: f64, alt: i32| truth.of_plot(&p, 10 * NS, (lat, -80.0), alt);
        assert_eq!(of(40.0, 5000), Some(0));
        assert_eq!(of(40.0053, 5000), Some(0), "589 m");
        assert_eq!(of(40.0055, 5000), None, "612 m");
        // The altitude gate: 300 ft is inside, 301 is not; a plot with no altitude passes.
        assert_eq!(of(40.0, 5300), Some(0));
        assert_eq!(of(40.0, 5301), None);
        assert_eq!(of(40.0, NONE_ALT), Some(0));
        // Two aircraft in one place 500 ft apart: the altitude tells them; without it neither.
        assert_eq!(of(40.5, 9000), Some(2));
        assert_eq!(of(40.5, 9500), Some(3));
        assert_eq!(of(40.5, NONE_ALT), None);
        // Half way between aircraft 0 and 1 (1.1 km from each) is neither's.
        assert_eq!(of(40.01, 5000), None);
        // 40.008 is 890 m from aircraft 0 (outside its gate) and 1,334 m from aircraft 1.
        assert_eq!(of(40.008, 5000), None);
    }

    // REQ: OA-TRK-481
    #[test]
    fn a_stretch_is_a_run_of_rows_of_one_key_with_the_flag() {
        let f = O_RADARS_SPLIT;
        let out = output(&[
            (1, K1, 40.0, -80.0, 5000.0, 0),
            (2, K1, 40.0, -80.0, 5000.0, f),
            (3, K1, 40.0, -80.0, 5000.0, f),
            (4, K1, 40.0, -80.0, 5000.0, 0),
            (5, K1, 40.0, -80.0, 5000.0, f),
            (6, K2, 40.0, -80.0, 5000.0, 0),
            (7, 0xABCDEF, 40.0, -80.0, 5000.0, f),
        ]);
        let by_key = rows_by_key(&out);
        // An address key is not a radar-only track.
        assert_eq!(by_key.keys().copied().collect::<Vec<_>>(), [K1, K2]);
        let tag = DEFAULT_SPLIT.tag;
        assert_eq!(tag, O_RADARS_SPLIT | O_CODE_CONFLICT);
        assert_eq!(stretches(&out, &by_key[&K1], tag), [(1, 2), (4, 4)]);
        assert!(stretches(&out, &by_key[&K2], tag).is_empty());
        assert!(flag_at(&out, &by_key, (K1, 3 * NS), tag));
        assert!(!flag_at(&out, &by_key, (K1, 4 * NS), tag));
        assert!(!flag_at(&out, &by_key, (K1, 0), tag));
        assert!(!flag_at(&out, &by_key, (K2 + 1, 3 * NS), tag));
        // The code conflict is the tag as well; a flag that is neither is not.
        assert!(!flag_at(&out, &by_key, (K1, 3 * NS), O_CODE_CONFLICT));
        let coded = output(&[
            (1, K1, 40.0, -80.0, 5000.0, O_CODE_CONFLICT),
            (2, K1, 40.0, -80.0, 5000.0, oa_track::O_COAST),
        ]);
        let by_key = rows_by_key(&coded);
        assert_eq!(stretches(&coded, &by_key[&K1], tag), [(0, 0)]);
    }

    /// Two tracks side by side for the seconds `from..=to`, `dlat` degrees and `dalt` feet apart.
    fn side_by_side(from: i64, to: i64, dlat: f64, dalt: f32) -> (usize, i64) {
        let mut rows = Vec::new();
        for t in from..=to {
            rows.push((t, K1, 40.0, -80.0, 5000.0, 0));
            rows.push((t, K2, 40.0 + dlat, -80.0, 5000.0 + dalt, 0));
        }
        let out = output(&rows);
        let by_key = rows_by_key(&out);
        duplicates(&out, &by_key, &DEFAULT_SPLIT, (0, 200 * NS))
    }

    // REQ: OA-TRK-481
    #[test]
    fn two_tracks_under_300_m_and_100_ft_apart_for_10_s_are_a_duplicate_pair() {
        // Rows at 1 to 10 s: ten seconds together. A row speaks for its track for 15 s more, so
        // the pair lies together to 25 s.
        assert_eq!(side_by_side(1, 10, 0.001, 0.0), (1, 25));
        // 0.0026 degree is 289 m, 0.0028 is 311 m.
        assert_eq!(side_by_side(1, 10, 0.0026, 0.0).0, 1);
        assert_eq!(side_by_side(1, 10, 0.0028, 0.0).0, 0);
        // 99 ft is inside, 100 ft is not.
        assert_eq!(side_by_side(1, 10, 0.001, 99.0).0, 1);
        assert_eq!(side_by_side(1, 10, 0.001, 100.0).0, 0);
        // Nine seconds together are not ten: the second track's rows start 7 s before the
        // first's go stale.
        let mut rows = Vec::new();
        for t in 1..=10 {
            rows.push((t, K1, 40.0, -80.0, 5000.0, 0));
        }
        rows.push((17, K2, 40.0, -80.0, 5000.0, 0));
        let out = output(&rows);
        let by_key = rows_by_key(&out);
        // K1 is alive to 25 s, K2 from 17 s: 9 s.
        assert_eq!(
            duplicates(&out, &by_key, &DEFAULT_SPLIT, (0, 200 * NS)).0,
            0
        );
        rows.pop();
        rows.push((16, K2, 40.0, -80.0, 5000.0, 0));
        let out = output(&rows);
        let by_key = rows_by_key(&out);
        assert_eq!(
            duplicates(&out, &by_key, &DEFAULT_SPLIT, (0, 200 * NS)),
            (1, 10)
        );
        // Two runs of one pair, each of 13 s (the second track's rows at 1 s and at 60 s, each
        // good for 15 s more; the first track's from 4 s to 12 s and from 63 s to 71 s): one
        // pair, 26 s. Counting each run's first nine seconds once for the pair gave 17.
        let mut rows = vec![
            (1, K2, 40.0, -80.0, 5000.0, 0),
            (60, K2, 40.0, -80.0, 5000.0, 0),
        ];
        for t in (4..=12).chain(63..=71) {
            rows.push((t, K1, 40.0, -80.0, 5000.0, 0));
        }
        rows.sort_by_key(|r| r.0);
        let out = output(&rows);
        let by_key = rows_by_key(&out);
        assert_eq!(
            duplicates(&out, &by_key, &DEFAULT_SPLIT, (0, 200 * NS)),
            (1, 26)
        );
    }

    // REQ: OA-TRK-481
    #[test]
    fn a_planted_pair_is_one_track_two_tracks_or_an_aircraft_with_no_track_by_who_took_its_plots() {
        let p = DEFAULT_SPLIT;
        // One pair: the kept radar's plots are labels 0 to 19 and the moved radar's 100 to 119,
        // one each every 5 s from 5 s to 100 s.
        let mut set = PlantSet::default();
        set.pairs.push(Planted {
            aircraft: 0,
            keep_site: 0,
            moved_site: 1,
            sep_m: 500.0,
            along: false,
            codes: None,
            dalt_ft: 0,
        });
        let mut assigned = Vec::new();
        for k in 0..20u32 {
            let t = (5 + 5 * i64::from(k)) * NS;
            set.plots.insert(k, (0, false, t));
            set.plots.insert(100 + k, (0, true, t));
            // The kept radar's plots all go to K1. The moved radar's go to K1 to 40 s, to K2
            // from 45 s to 70 s, and to no track after.
            assigned.push((t, K1, k, 0, 0));
            if k < 8 {
                assigned.push((t, K1, 100 + k, 1, 0));
            } else if k < 14 {
                assigned.push((t, K2, 100 + k, 1, 0));
            } else {
                assigned.push((t, K1, 100 + k, 1, HOW_UNAPPLIED));
            }
        }
        // K1 carries the flag from 20 s to 30 s.
        let mut rows = Vec::new();
        for t in 5..=100 {
            let up = (20..=30).contains(&t);
            rows.push((
                t,
                K1,
                40.0,
                -80.0,
                5000.0,
                if up { O_RADARS_SPLIT } else { 0 },
            ));
        }
        let out = output(&rows);
        let by_key = rows_by_key(&out);
        let truth = TruthIndex::new(&[]);
        let got = planted_outcomes(
            &p,
            (&out, &assigned),
            &by_key,
            &set,
            (&truth, &[]),
            &mut Vec::new(),
        );
        assert_eq!(got.len(), 1);
        let o = got[0];
        // Both in view from 5 s to 100 s.
        assert_eq!(o.both_s, 96);
        // One track holds both while K1 took a moved plot in the last 30 s: 5 s to 69 s.
        assert_eq!(o.one_track_s, 65);
        assert_eq!(o.flagged_s, 11);
        assert_eq!(o.first_flag_s, Some(15));
        // Silent from 5 s to 19 s (15 s) and from 31 s to the end of the one track at 69 s (39 s).
        assert_eq!((o.code_flagged_s, o.longest_silent_s), (0, 39));
        assert_eq!((o.sites, o.cal_tracks), ((0, 1), None));
        // K1 has three plots of each within 40 s from 15 s (5, 10, 15) to the end of the one
        // track at 69 s (30, 35 and 40 of the moved radar's are within 40 s until 70 s).
        assert_eq!((o.settled_s, o.settled_flagged_s), (55, 11));
        // Then two tracks while K2's last moved plot (70 s) is within 30 s: 70 s to 99 s.
        assert_eq!(o.two_tracks_s, 30);
        // At 100 s no track has taken a moved plot in 30 s.
        assert_eq!(o.untracked_s, 1);
        assert_eq!(o.untracked_flagged_s, 0);
        assert_eq!(o.both_s, o.one_track_s + o.two_tracks_s + o.untracked_s);
        // K1 alone holds the pair until K2 takes a moved plot at 45 s: 5 s to 44 s, with the
        // flag's 11 s among them; the 29 s without it have no view to be judged by.
        assert_eq!((o.merged_s, o.merged_flagged_s), (40, 11));
        assert_eq!(o.silent, [29, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!((o.longest_tellable_s, o.longest_untracked_s), (0, 1));
        // Two tracks came after the one track, so no merged second is after them; the one
        // second with no track for the second aircraft is.
        assert_eq!((o.merged_after_two_s, o.merged_after_two_silent_s), (0, 0));
        // Silent from 5 s to 19 s before the first tag and from 31 s to 44 s after it.
        assert_eq!((o.silent_before_s, o.silent_after_s), (15, 14));
        assert_eq!(
            (o.untracked_after_two_s, o.longest_untracked_after_two_s),
            (1, 1)
        );
        // With a view of the two radars on K1 at 31 s to 33 s that the separation is clear in
        // and whose statistic is under the threshold, those three seconds are silent where
        // the radars could tell; the direction of the offset is not known (no truth), so the
        // expected statistic is none and the view counts as hidden.
        let view = PairView {
            radars: (0, 1),
            plots: (8, 8),
            kind: PairKind::Joint,
            chi2: 3.0,
            limit: 18.4,
            resid: [0.0; 2],
            cov: [100.0 * 100.0, 0.0, 100.0 * 100.0],
            in_use: true,
        };
        let views: Vec<ViewRow> = (31..=33)
            .map(|sec| ViewRow {
                sec,
                key: K1,
                active: false,
                counts: (0, 0, 0),
                sites: (0, 1),
                view,
            })
            .collect();
        let got = planted_outcomes(
            &p,
            (&out, &assigned),
            &by_key,
            &set,
            (&truth, &views),
            &mut Vec::new(),
        );
        // 26 s with no record of the two radars, 3 s judged with nothing expected.
        assert_eq!(got[0].silent, [0, 26, 0, 0, 0, 3, 0, 0, 0, 0, 0]);
    }

    // REQ: OA-TRK-481
    #[test]
    fn a_silence_is_classed_by_the_expected_statistic_as_a_share_of_the_threshold() {
        // 100 m each way: 500 m east gives 25, north the same, on any direction.
        let c = [100.0 * 100.0, 0.0, 100.0 * 100.0];
        assert_eq!(expected_stat(500.0, [1.0, 0.0], c), Some(25.0));
        assert_eq!(expected_stat(500.0, [0.0, 1.0], c), Some(25.0));
        // East 100 m and north 200 m: the offset north is hidden four times as well.
        let c = [100.0 * 100.0, 0.0, 200.0 * 200.0];
        assert_eq!(expected_stat(500.0, [0.0, 1.0], c), Some(6.25));
        assert_eq!(expected_stat(500.0, [1.0, 0.0], c), Some(25.0));
        // A covariance that is not positive definite gives none.
        assert_eq!(expected_stat(500.0, [1.0, 0.0], [1.0, 2.0, 1.0]), None);
        assert_eq!(expected_stat(500.0, [1.0, 0.0], [0.0, 0.0, 1.0]), None);
        let view = |kind: PairKind, chi2: f64, limit: f64| PairView {
            radars: (0, 1),
            plots: (8, 8),
            kind,
            chi2,
            limit,
            resid: [0.0; 2],
            cov: [100.0 * 100.0, 0.0, 100.0 * 100.0],
            in_use: true,
        };
        let east = Some([1.0, 0.0]);
        let of = |sep: f64, chi2: f64, limit: f64| {
            silence_of(Some(&view(PairKind::Joint, chi2, limit)), sep, east)
        };
        assert_eq!(silence_of(None, 500.0, east), Silence::NoRecord);
        let few = view(PairKind::Few, 0.0, 18.4);
        assert_eq!(silence_of(Some(&few), 500.0, east), Silence::Few);
        let none = view(PairKind::NoPath, 0.0, 18.4);
        assert_eq!(silence_of(Some(&none), 500.0, east), Silence::NoPath);
        let paths = view(PairKind::Paths, 0.0, 18.4);
        assert_eq!(silence_of(Some(&paths), 500.0, east), Silence::Paths);
        // Expected 25 on a threshold of 100 is a quarter; of 50 a half; of 25 the whole; of
        // 12.5 twice.
        assert_eq!(of(500.0, 0.0, 100.0), Silence::Hidden);
        assert_eq!(of(500.0, 0.0, 50.0), Silence::NearlyHidden);
        assert_eq!(of(500.0, 0.0, 25.0), Silence::MarginalUnder);
        assert_eq!(of(500.0, 18.4, 25.0), Silence::MarginalUnder);
        assert_eq!(of(500.0, 18.5, 25.0), Silence::MarginalOver);
        assert_eq!(of(500.0, 0.0, 12.5), Silence::ClearUnder);
        assert_eq!(of(500.0, 18.5, 12.5), Silence::ClearOver);
        // No direction: nothing expected.
        let joint = view(PairKind::Joint, 0.0, 12.5);
        assert_eq!(silence_of(Some(&joint), 500.0, None), Silence::Hidden);
        for (class, _) in SILENCES {
            let could = matches!(
                class,
                Silence::MarginalOver
                    | Silence::MarginalUnder
                    | Silence::ClearOver
                    | Silence::ClearUnder
            );
            assert_eq!(class.tellable(), could);
        }
    }

    // REQ: OA-TRK-481
    #[test]
    fn the_planted_codes_are_discrete_and_differ_by_kind() {
        let discrete = |c: u16| c != NONE_CODE && c & 0o77 != 0 && c != 0o1200 && c < 0o7000;
        assert_eq!(plant_codes(PlantCodes::Recorded, 5), None);
        for at in [0usize, 1, 62, 63, 64, 251, 252, 447, 448, 5000] {
            let (a, b) = plant_codes(PlantCodes::Own, at).unwrap();
            assert!(discrete(a) && discrete(b) && a != b, "{at}: {a:o} {b:o}");
            assert_eq!(plant_codes(PlantCodes::OneVfr, at), Some((a, 0o1200)));
            assert_eq!(plant_codes(PlantCodes::OneNone, at), Some((a, NONE_CODE)));
            assert_eq!(plant_codes(PlantCodes::BothVfr, at), Some((0o1200, 0o1200)));
        }
        assert_eq!(plant_codes(PlantCodes::Own, 0), Some((0o2101, 0o2501)));
        assert_eq!(plant_codes(PlantCodes::Own, 62), Some((0o2177, 0o2577)));
        assert_eq!(plant_codes(PlantCodes::Own, 63), Some((0o3101, 0o3501)));
        // Two pairs next to one another in the list never share a code.
        let (a0, b0) = plant_codes(PlantCodes::Own, 10).unwrap();
        let (a1, b1) = plant_codes(PlantCodes::Own, 11).unwrap();
        assert!(a0 != a1 && a0 != b1 && b0 != a1 && b0 != b1);
    }

    // REQ: OA-TRK-481
    #[test]
    fn a_run_is_ten_plots_of_one_aircraft_in_a_row_and_a_change_of_aircraft_is_two_runs() {
        let seq = |parts: &[(u32, usize, u16)]| -> Vec<(i64, u32, u16)> {
            let mut v = Vec::new();
            for &(aircraft, n, code) in parts {
                for _ in 0..n {
                    v.push((v.len() as i64 * 5 * NS, aircraft, code));
                }
            }
            v
        };
        // Ten plots are a run and nine are not.
        assert_eq!(runs_of(&seq(&[(7, 9, 0o1200)]), 10).len(), 0);
        let one = runs_of(&seq(&[(7, 10, 0o1200)]), 10);
        assert_eq!(
            one,
            [Run {
                aircraft: 7,
                plots: 10,
                first_ns: 0,
                last_ns: 45 * NS,
                code_first: 0o1200,
                code_last: 0o1200,
                code_changes: 0,
            }]
        );
        // Aircraft 7, three plots of aircraft 8 (too few to be a run), aircraft 7 again with
        // another code: one run of 7 whose code changed once.
        let back = runs_of(
            &seq(&[(7, 10, 0o1200), (8, 3, 0o4321), (7, 12, 0o1201)]),
            10,
        );
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].plots, back[0].code_changes), (22, 1));
        assert_eq!((back[0].code_first, back[0].code_last), (0o1200, 0o1201));
        assert_eq!((back[0].first_ns, back[0].last_ns), (0, 24 * 5 * NS));
        // Aircraft 7 then aircraft 8: two runs, a change of aircraft. Plots with no code do not
        // change the code.
        let hop = runs_of(
            &seq(&[
                (7, 10, 0o1200),
                (7, 2, NONE_CODE),
                (8, 1, NONE_CODE),
                (8, 10, 0o1200),
            ]),
            10,
        );
        assert_eq!(hop.len(), 2);
        assert_eq!(
            (hop[0].aircraft, hop[0].plots, hop[0].code_changes),
            (7, 12, 0)
        );
        assert_eq!(
            (hop[1].aircraft, hop[1].plots, hop[1].code_first),
            (8, 11, 0o1200)
        );
        assert_eq!(hop[1].first_ns, 12 * 5 * NS);
        // A code that changes inside a run is counted each time it differs from the one before.
        let twice = runs_of(&seq(&[(7, 4, 0o1200), (7, 4, 0o7700), (7, 4, 0o1200)]), 10);
        assert_eq!(twice[0].code_changes, 2);
    }

    // REQ: OA-TRK-481
    #[test]
    fn the_report_names_no_aircraft_and_gives_the_rate_of_tracks_flagged() {
        let r = SplitReport {
            radar_keys: 200,
            radar_keys_minute: 150,
            radar_key_hours: 10.0,
            flagged_keys: 2,
            flagged_rows: 9,
            episodes: vec![
                Episode {
                    key: K1,
                    on_ns: 10 * NS,
                    off_ns: 25 * NS,
                    class: Class::OneAlone,
                    plots: 10,
                    plots_no_height: 7,
                    radars: 1,
                    checks: O_CODE_CONFLICT,
                },
                Episode {
                    key: K2,
                    on_ns: 10 * NS,
                    off_ns: 12 * NS,
                    class: Class::TwoAircraft,
                    plots: 10,
                    plots_no_height: 0,
                    radars: 2,
                    checks: O_RADARS_SPLIT,
                },
            ],
            dup_pairs: 3,
            dup_pair_s: 40,
            hops: Hops {
                hops: 4,
                keys: 3,
                apart: [1, 0, 2, 1],
                code_changed: 2,
                code_same: 1,
                split_flagged: 1,
                code_flagged: 0,
                one_aircraft_keys: 50,
                one_aircraft_code_changed: 6,
            },
            ..SplitReport::default()
        };
        let text = render_split("as recorded", &r, &DEFAULT_SPLIT);
        assert!(
            text.contains("2AC? (radars split) on 2 tracks, 9 rows, 2 stretches"),
            "{text}"
        );
        assert!(text.contains("one ADS-B aircraft, nothing else within 1 NM: 1 stretches on 1 tracks, 15 s (plots mostly without height 1, one radar 1)"), "{text}");
        assert!(
            text.contains("two ADS-B aircraft on the track: 1 stretches on 1 tracks, 2 s"),
            "{text}"
        );
        // The track with two aircraft on it is not a false flag: 1 of 200.
        assert!(
            text.contains("no two ADS-B aircraft on them: 1 of 200 (0.50 %), 0.100 per track-hour"),
            "{text}"
        );
        assert!(text.contains("3 pairs, 40 s"), "{text}");
        assert!(
            text.contains("with the code conflict among the flags: 1 stretches on 1 tracks"),
            "{text}"
        );
        // The stretches not on two aircraft: one, of 15 s.
        assert!(
            text.contains(
                "those stretches last: median 15 s, longest 15 s, 0 of them 30 s or more"
            ),
            "{text}"
        );
        assert!(text.contains("(10 plots or more of each in turn): 4 changes on 3 tracks; the two aircraft were under 500 m apart at 1, up to 1 NM at 0, farther at 2, not known at 1; the code changed with it at 2, stayed at 1; 2AC? within 60 s after on 1, code conflict on 0; tracks of one aircraft alone 50, with a code change 6"), "{text}");
        assert!(!text.contains("planted"));
    }
}
