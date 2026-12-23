//! Counts the conflict alerts two tracks of one aircraft raise against each other, and how many of
//! those pairs of tracks one radar's second returns feed (row w2-47). Shell (B1): the session's
//! fusion on the radar plots alone, the conflict alert of `incident` on its tracks, and the ADS-B
//! reports, withheld from the fusion, to say which aircraft a track is on. Aggregates only.

use crate::incident::{analyse, AlertRec, Params, TERMINAL_H_NM, TERMINAL_V_FT};
use crate::reader::{Capture, NM_M};
use crate::run::{run_engine, Engine, RunResult};
use crate::sites::SiteFit;
use crate::truth::{dist_m, Truth, NS};
use oa_regional_session::runtime::RegionalRunProfile;
use oa_regional_session::surveillance::regional_ca_config;
use oa_track::{O_CODE_CONFLICT, O_HAS_ALT, O_RADARS_SPLIT, O_TICK};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

/// A track is on the nearest ADS-B aircraft within this, metres (half a nautical mile), and
/// [`ON_ALT_FT`].
const ON_RADIUS_M: f64 = NM_M / 2.0;
/// Feet.
const ON_ALT_FT: f64 = 300.0;
/// Two plots of one radar this close in time are of one scan: under half the shortest scan.
const SAME_SCAN_NS: i64 = 1_500_000_000;
/// Two tracks fly together when they are under this apart, metres, with [`TOGETHER_ALT_FT`] and for
/// [`TOGETHER_S`]: the duplicate tracks of row w1-10, which need no ADS-B report.
const TOGETHER_M: f64 = 300.0;
/// Feet.
const TOGETHER_ALT_FT: f64 = 100.0;
/// Seconds.
const TOGETHER_S: usize = 10;
/// The scans in which a radar must feed both tracks for the pair to count as fed by second returns.
const SHARED_SCANS: usize = 3;
/// The plots a track is born on.
const BIRTH_PLOTS: usize = 3;

/// The plots a track took, `(time, radar)` in time order.
type Plots = [(i64, u16)];
/// Those of every track.
type Fed = BTreeMap<u32, Vec<(i64, u16)>>;

/// How many of `plots` have a plot of the same radar in the same scan among `others`.
fn shared_scans(plots: &Plots, others: &Plots) -> usize {
    let near = |t: i64, radar: u16| {
        let from = others.partition_point(|&(o, _)| o < t.saturating_sub(SAME_SCAN_NS));
        others
            .iter()
            .skip(from)
            .take_while(|&&(o, _)| o <= t.saturating_add(SAME_SCAN_NS))
            .any(|&(_, r)| r == radar)
    };
    plots.iter().filter(|&&(t, radar)| near(t, radar)).count()
}

/// Whether the younger of two tracks was born on second returns: of the plots that began it, more
/// than half have a plot of the same radar and scan that the older track took.
fn born_on_second_returns(a: &Plots, b: &Plots) -> bool {
    let (older, younger) = if a.first() <= b.first() {
        (a, b)
    } else {
        (b, a)
    };
    let birth = younger.get(..BIRTH_PLOTS).unwrap_or(younger);
    !birth.is_empty() && shared_scans(birth, older) * 2 > birth.len()
}

/// What two tracks are on, over the seconds asked about. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum On {
    One,
    Two,
    /// In most of the seconds one of them at least is on no ADS-B aircraft.
    Unknown,
}

/// Judges by the greater part of the seconds, each of which gives the aircraft each track is on.
fn judge(seconds: &[(Option<u32>, Option<u32>)]) -> On {
    let count = |f: &dyn Fn(u32, u32) -> bool| {
        seconds
            .iter()
            .filter(|(a, b)| a.zip(*b).is_some_and(|(a, b)| f(a, b)))
            .count()
    };
    let (one, two) = (count(&|a, b| a == b), count(&|a, b| a != b));
    if (one + two) * 2 <= seconds.len() {
        On::Unknown
    } else if one > two {
        On::One
    } else {
        On::Two
    }
}

/// The rows of a run by track and second, and which aircraft each is on. A7.2: cold.
struct Tracks<'a> {
    res: &'a RunResult,
    truth: &'a Truth,
    rows: HashMap<(u32, i64), usize>,
    on: HashMap<(u32, i64), Option<u32>>,
}

impl<'a> Tracks<'a> {
    fn new(res: &'a RunResult, truth: &'a Truth) -> Self {
        let mut rows = HashMap::new();
        for (i, ((t, addr), flags)) in (res.out.t_ns.iter().zip(&res.out.addr))
            .zip(&res.out.flags)
            .enumerate()
        {
            if flags & O_TICK != 0 && t.rem_euclid(NS) == 0 {
                rows.insert((*addr, t.div_euclid(NS)), i);
            }
        }
        Tracks {
            res,
            truth,
            rows,
            on: HashMap::new(),
        }
    }

    /// Position, degrees, and altitude, feet, of a track at a second.
    fn at(&self, key: u32, second: i64) -> Option<((f64, f64), Option<f64>)> {
        let i = *self.rows.get(&(key, second))?;
        let out = &self.res.out;
        let pos = (
            f64::from(*out.lat_e7.get(i)?) / 1e7,
            f64::from(*out.lon_e7.get(i)?) / 1e7,
        );
        let alt = (out.flags.get(i)? & O_HAS_ALT != 0).then_some(f64::from(*out.alt_ft.get(i)?));
        Some((pos, alt))
    }

    /// The nearest ADS-B aircraft within the limits.
    fn aircraft(&mut self, key: u32, second: i64) -> Option<u32> {
        if let Some(known) = self.on.get(&(key, second)) {
            return *known;
        }
        let (pos, alt) = self.at(key, second)?;
        let mut best: Option<(f64, u32)> = None;
        for icao in self.truth.aircraft() {
            let Some(p) = self.truth.at(icao, second * NS) else {
                continue;
            };
            let off = dist_m(pos, (p.lat_deg, p.lon_deg));
            let level = p
                .alt_ft
                .zip(alt)
                .is_none_or(|(x, y)| (x - y).abs() <= ON_ALT_FT);
            if level && off <= ON_RADIUS_M && best.is_none_or(|(b, _)| off < b) {
                best = Some((off, icao));
            }
        }
        let found = best.map(|(_, icao)| icao);
        self.on.insert((key, second), found);
        found
    }

    /// Whether the two tracks fly together over the seconds given.
    fn together(&self, a: u32, b: u32, seconds: impl Iterator<Item = i64>) -> bool {
        let near = |s: &i64| {
            let ((p, pa), (q, qa)) = self.at(a, *s).zip(self.at(b, *s))?;
            let level = (pa? - qa?).abs() < TOGETHER_ALT_FT;
            (level && dist_m(p, q) < TOGETHER_M).then_some(())
        };
        seconds
            .filter(|s| near(s).is_some())
            .take(TOGETHER_S)
            .count()
            == TOGETHER_S
    }

    fn judge(&mut self, a: u32, b: u32, seconds: impl Iterator<Item = i64>) -> On {
        let on: Vec<_> = seconds
            .filter(|s| self.rows.contains_key(&(a, *s)) && self.rows.contains_key(&(b, *s)))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|s| (self.aircraft(a, s), self.aircraft(b, s)))
            .collect();
        judge(&on)
    }
}

/// The pairs of tracks one radar fed in the same scan, [`SHARED_SCANS`] times or more, while they
/// were on one aircraft.
fn second_return_pairs(fed: &Fed, tracks: &mut Tracks<'_>) -> BTreeSet<(u32, u32)> {
    let mut by_radar: BTreeMap<u16, Vec<(i64, u32)>> = BTreeMap::new();
    for (key, plots) in fed {
        for (t, radar) in plots {
            by_radar.entry(*radar).or_default().push((*t, *key));
        }
    }
    let mut shared: BTreeMap<(u32, u32), BTreeSet<i64>> = BTreeMap::new();
    for list in by_radar.values_mut() {
        list.sort_unstable();
        for (i, (t, a)) in list.iter().enumerate() {
            let second = t.div_euclid(NS) + 1;
            let Some((pos, _)) = tracks.at(*a, second) else {
                continue;
            };
            for (_, b) in list
                .iter()
                .skip(i + 1)
                .take_while(|(o, _)| o - t <= SAME_SCAN_NS)
                .filter(|(_, b)| b != a)
            {
                if tracks
                    .at(*b, second)
                    .is_some_and(|(q, _)| dist_m(pos, q) <= 2.0 * ON_RADIUS_M)
                {
                    let pair = (*a.min(b), *a.max(b));
                    shared.entry(pair).or_default().insert(second);
                }
            }
        }
    }
    shared
        .into_iter()
        .filter(|((a, b), seconds)| {
            seconds.len() >= SHARED_SCANS
                && tracks.judge(*a, *b, seconds.iter().copied()) == On::One
        })
        .map(|(pair, _)| pair)
        .collect()
}

/// Episodes and distinct pairs.
fn tally(list: &[&AlertRec]) -> String {
    let pairs: BTreeSet<(u32, u32)> = list.iter().map(|r| (r.addr_a, r.addr_b)).collect();
    format!("{} on {} pairs", list.len(), pairs.len())
}

/// The alerts of a run under one pair of minima, by what the two tracks are on.
fn alert_lines(minima: (f64, f64), fed: &Fed, tracks: &mut Tracks<'_>) -> Result<String, String> {
    let params = Params {
        h_m: minima.0,
        v_ft: minima.1,
        event_ns: tracks.res.first_ns,
        window_ns: NS,
        pair: None,
        subject: None,
        event_pos: None,
    };
    let a = analyse(&tracks.res.out, tracks.truth, &params)?;
    let mut by: [Vec<&AlertRec>; 4] = Default::default();
    let [one, two, together, unknown] = &mut by;
    for r in &a.alerts {
        let seconds = r.start_ns.div_euclid(NS)..=r.end_ns.div_euclid(NS);
        match tracks.judge(r.addr_a, r.addr_b, seconds.clone()) {
            On::One => one.push(r),
            On::Two => two.push(r),
            On::Unknown if tracks.together(r.addr_a, r.addr_b, seconds) => together.push(r),
            On::Unknown => unknown.push(r),
        }
    }
    let none = Vec::new();
    let plots = |key: u32| fed.get(&key).unwrap_or(&none).as_slice();
    let of_one = |list: &[&AlertRec]| {
        let pick = |f: &dyn Fn(&Plots, &Plots) -> bool| {
            let picked = list.iter().copied();
            tally(
                &picked
                    .filter(|r| f(plots(r.addr_a), plots(r.addr_b)))
                    .collect::<Vec<_>>(),
            )
        };
        format!(
            "{} (the younger born on second returns {}; one radar feeds both in {SHARED_SCANS} scans \
             or more {})",
            tally(list),
            pick(&born_on_second_returns),
            pick(&|a, b| shared_scans(a, b) >= SHARED_SCANS),
        )
    };
    Ok(format!(
        "  minima {:.0} m, {:.0} ft: alerts {}\n    on one aircraft by ADS-B {}\n    not known by \
         ADS-B, flying together {}\n    on two aircraft {}; not known {}; cycles short of work {}, \
         alerts lost {}\n",
        minima.0,
        minima.1,
        tally(&a.alerts.iter().collect::<Vec<_>>()),
        of_one(one),
        of_one(together),
        tally(two),
        tally(unknown),
        a.work_short,
        a.log_overflow,
    ))
}

/// The counts of one capture.
pub fn measure(name: &str, cap: &Capture, fits: &[SiteFit]) -> Result<String, String> {
    let res = run_engine(cap, fits, false, false, Engine::Session).map_err(|e| format!("{e:?}"))?;
    let truth = Truth::new(&cap.ads, &cap.callsigns, &BTreeMap::new());
    let mut fed = Fed::new();
    for ((t, key), radar) in &res.plot_radar {
        fed.entry(*key).or_default().push((*t, *radar));
    }
    fed.values_mut().for_each(|plots| plots.sort_unstable());
    let flagged: BTreeSet<u32> = (res.out.addr.iter().zip(&res.out.flags))
        .filter(|(_, f)| **f & (O_CODE_CONFLICT | O_RADARS_SPLIT) != 0)
        .map(|(addr, _)| *addr)
        .collect();
    let mut tracks = Tracks::new(&res, &truth);
    let split = second_return_pairs(&fed, &mut tracks);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{name}: {:.2} h, {} tracks, {} with the two-aircraft flag; pairs of tracks of one aircraft \
         that one radar feeds in {SHARED_SCANS} scans or more: {}",
        (res.last_ns - res.first_ns) as f64 / 3.6e12,
        fed.len(),
        flagged.len(),
        split.len(),
    );
    let own = regional_ca_config(RegionalRunProfile::scale_tracks().surveillance, None);
    let session = (own.default_volume.h_m, own.default_volume.v_ft);
    for minima in [session, (TERMINAL_H_NM * NM_M, TERMINAL_V_FT)] {
        out.push_str(&alert_lines(minima, &fed, &mut tracks)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = NS;

    // Same radar and at most 1.5 s apart, either way round.
    #[test]
    fn plots_of_one_radar_and_scan_are_shared() {
        let older = [(0, 1), (5 * S, 1), (6 * S, 2), (10 * S, 1)];
        assert_eq!(shared_scans(&[(S, 1), (6 * S, 1), (11 * S, 1)], &older), 3);
        assert_eq!(shared_scans(&[(S + S / 2, 1)], &older), 1);
        assert_eq!(shared_scans(&[(S + S / 2 + 1, 1)], &older), 0);
        assert_eq!(shared_scans(&[(S, 2), (2 * S, 1)], &older), 0);
        assert_eq!(shared_scans(&[(S, 1)], &[]), 0);
    }

    // Two of the three plots that began the younger track, whichever is given first.
    #[test]
    fn a_birth_is_on_second_returns_when_most_of_its_plots_are() {
        let older = [(0, 1), (5 * S, 1), (10 * S, 1), (20 * S, 1)];
        let both = |younger: &[(i64, u16)]| {
            let one = born_on_second_returns(&older, younger);
            assert_eq!(one, born_on_second_returns(younger, &older));
            one
        };
        assert!(both(&[(5 * S + 1, 1), (10 * S + 1, 1), (15 * S, 1)]));
        assert!(!both(&[
            (5 * S + 1, 1),
            (15 * S, 1),
            (17 * S, 1),
            (20 * S, 1)
        ]));
        assert!(!born_on_second_returns(&older, &[]));
    }

    #[test]
    fn a_pair_is_judged_by_most_of_its_seconds() {
        let (one, two, no) = ((Some(1), Some(1)), (Some(1), Some(2)), (Some(1), None));
        assert_eq!(judge(&[one, one, two]), On::One);
        assert_eq!(judge(&[one, two, two]), On::Two);
        assert_eq!(judge(&[one, one, no, no]), On::Unknown);
        assert_eq!(judge(&[one, one, one, no, no]), On::One);
        assert_eq!(judge(&[]), On::Unknown);
    }
}
