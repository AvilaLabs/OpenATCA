//! R20 of EUROCONTROL-SPEC-0147 Ed 1.3 (4.2.16) against two truths. The library scorer's rule
//! (a track alive at a scoring time that never lies within 1,852 m and 500 ft of a truth point)
//! is applied to the same radar-visible ADS-B truth, and again to that truth plus the radar-seen
//! ADS-B aircraft that are slow and the STARS Established tracks (a point of a STARS track claims
//! unless both codes are present and differ). A STARS aircraft with several of our tracks on it at
//! once is counted as a duplicate there, as the library counts a duplicate of an ADS-B aircraft.
use super::{dist_m, near_cells, track_state, truth_at, Index, Sample, ScoreParams, NS};
use crate::run::RunResult;
use oa_track::radar::{NONE_ALT, NONE_CODE};
use oa_track::O_TICK;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const NM_M: f64 = 1_852.0;
const GATE_M: f64 = 1_852.0;
const GATE_ALT_FT: f64 = 500.0;
const MIN_REPORTS: usize = 3;
/// A STARS track point is used at a scoring time when it is at most this far from it, ns.
const STARS_NEAR_NS: i64 = 3 * NS;

/// The R20 counts of one truth.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct R20Counts {
    /// Falsely confirmed tracks with at least 3 reports, within 9 NM (3 NM service) of a truth.
    pub near_9nm: u64,
    /// The same within 7 NM (5 NM service).
    pub near_7nm: u64,
    /// With at least 3 reports and no truth within 9 NM.
    pub away: u64,
    /// With fewer than 3 reports.
    pub short: u64,
    /// Of the near ones, tracks on at least half their scoring times within 4 km of a STARS
    /// record that is not Established (flagged, never truth).
    pub near_pending_stars: u64,
    /// Of the near ones, those that carry a Mode 3/A code at some row (the spec's false target
    /// reports carry an identity; a track with none is assessed locally and left out here).
    pub near_9nm_coded: u64,
    pub near_7nm_coded: u64,
}

/// STARS aircraft with more than one of our tracks on them at once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StarsDups {
    pub aircraft: usize,
    pub aircraft_with_duplicate: usize,
    /// Sum over STARS aircraft of the most tracks at once beyond one.
    pub extra_tracks: usize,
    /// The same count over the ADS-B aircraft of the truth.
    pub ads_extra_tracks: usize,
}

struct Tp {
    lat: f64,
    lon: f64,
    alt: i32,
    code: u16,
    stars: Option<u32>,
    /// The aircraft: the STARS track number, or the ADS-B aircraft index with bit 40 set.
    who: u64,
}

const ADS_WHO: u64 = 1 << 40;

/// What the truth is: ADS-B only (as the library), or with the slow ADS-B aircraft and STARS.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Truth {
    AdsOnly,
    AdsAndStars,
}

fn alt_ok(a: i32, b: i32) -> bool {
    a == NONE_ALT || b == NONE_ALT || f64::from((a - b).abs()) <= GATE_ALT_FT
}

/// Whether a track at distance `d_m`, altitude `alt` and code `code` claims truth point `q`: within
/// 1,852 m and 500 ft, and for a STARS point not both codes present and different.
fn claims(d_m: f64, alt: i32, code: u16, q: &Tp) -> bool {
    let code_ok = q.stars.is_none() || code == NONE_CODE || q.code == NONE_CODE || code == q.code;
    d_m <= GATE_M && alt_ok(alt, q.alt) && code_ok
}

/// The truth points at each scoring time.
fn truth_by_time(
    ix: &Index<'_>,
    p: &ScoreParams,
    samples: &[Vec<Sample>],
    kind: Truth,
    first_ns: i64,
    last_ns: i64,
) -> BTreeMap<i64, Vec<Tp>> {
    let mut by_t: BTreeMap<i64, Vec<Tp>> = BTreeMap::new();
    for (ai, v) in samples.iter().enumerate() {
        let Some(tr) = ix.truths.get(ai) else {
            continue;
        };
        for s in v {
            let use_it = match kind {
                Truth::AdsOnly => s.visible,
                Truth::AdsAndStars => s.seen,
            };
            if !use_it {
                continue;
            }
            if let Some(q) = truth_at(tr, s.t, p.bracket_ns) {
                by_t.entry(s.t).or_default().push(Tp {
                    lat: q.lat,
                    lon: q.lon,
                    alt: q.alt,
                    code: NONE_CODE,
                    stars: None,
                    who: ADS_WHO | ai as u64,
                });
            }
        }
    }
    if kind == Truth::AdsAndStars {
        // Every scoring time of the run, so a time with no ADS-B aircraft is still judged against
        // STARS.
        let mut t = (first_ns.div_euclid(p.step_ns) + 1) * p.step_ns;
        while t <= last_ns {
            by_t.entry(t).or_default();
            t += p.step_ns;
        }
        for (&t, list) in &mut by_t {
            let bin = t.div_euclid(p.step_ns);
            let mut best: HashMap<u32, (i64, usize)> = HashMap::new();
            for b in bin - 1..=bin + 1 {
                for &i in ix.refs_by_bin.get(&b).into_iter().flatten() {
                    let Some(r) = ix.cap.refs.get(i) else {
                        continue;
                    };
                    let dt = (r.time_ns - t).abs();
                    if dt <= STARS_NEAR_NS && best.get(&r.track_no).is_none_or(|(d, _)| dt < *d) {
                        best.insert(r.track_no, (dt, i));
                    }
                }
            }
            for (no, (_, i)) in best {
                if let Some(r) = ix.cap.refs.get(i) {
                    list.push(Tp {
                        lat: r.lat_deg,
                        lon: r.lon_deg,
                        alt: r.alt_ft,
                        code: r.code,
                        stars: Some(no),
                        who: u64::from(no),
                    });
                }
            }
        }
    }
    by_t
}

#[derive(Default)]
struct Acc {
    claimed: bool,
    near_m: f64,
    alive: u32,
    pending_near: u32,
}

/// R20 against `kind`, with the duplicates on STARS aircraft.
pub fn r20(
    ix: &Index<'_>,
    p: &ScoreParams,
    run: &RunResult,
    samples: &[Vec<Sample>],
    kind: Truth,
) -> (R20Counts, StarsDups) {
    let truth = truth_by_time(ix, p, samples, kind, run.first_ns, run.last_ns);
    let mut acc: BTreeMap<u32, Acc> = BTreeMap::new();
    let mut dup_max: BTreeMap<u64, usize> = BTreeMap::new();
    let mut seen_stars: BTreeSet<u32> = BTreeSet::new();
    let pending: BTreeMap<i64, Vec<usize>> = {
        let mut m: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
        for (i, r) in ix.cap.pending_refs.iter().enumerate() {
            m.entry(r.time_ns.div_euclid(p.step_ns))
                .or_default()
                .push(i);
        }
        m
    };
    for (&t, pts) in &truth {
        let mut hash: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, q) in pts.iter().enumerate() {
            hash.entry(super::cell(q.lat, q.lon)).or_default().push(i);
            if let Some(no) = q.stars {
                seen_stars.insert(no);
            }
        }
        let bin = t.div_euclid(p.step_ns);
        let mut users: HashMap<u64, usize> = HashMap::new();
        for (&k, rows) in &ix.keys {
            let Some(s) = track_state(ix.out, rows, t, p.stale_ns) else {
                continue;
            };
            let a = acc.entry(k).or_insert_with(|| Acc {
                near_m: f64::INFINITY,
                ..Acc::default()
            });
            a.alive += 1;
            let here = (s.pos.lat, s.pos.lon);
            let mut best: Option<(f64, u64)> = None;
            let mut m = f64::INFINITY;
            for c in near_cells(s.pos.lat, s.pos.lon) {
                for &i in hash.get(&c).map_or(&[][..], Vec::as_slice) {
                    let Some(q) = pts.get(i) else { continue };
                    let d = dist_m(here, (q.lat, q.lon));
                    m = m.min(d);
                    if claims(d, s.pos.alt, s.pos.code, q) && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, q.who));
                    }
                }
            }
            match best {
                Some((_, who)) => {
                    a.claimed = true;
                    *users.entry(who).or_default() += 1;
                }
                None => {
                    // The nearest truth over the whole 9 NM vicinity, not only the cells above.
                    let mut mm = m;
                    if mm > 2.0 * NM_M {
                        for q in pts {
                            mm = mm.min(dist_m(here, (q.lat, q.lon)));
                        }
                    }
                    if mm <= 9.0 * NM_M {
                        a.near_m = a.near_m.min(mm);
                    }
                }
            }
            let near_pending = [bin - 1, bin].iter().any(|b| {
                pending.get(b).into_iter().flatten().any(|&i| {
                    ix.cap
                        .pending_refs
                        .get(i)
                        .is_some_and(|r| dist_m(here, (r.lat_deg, r.lon_deg)) <= p.ref_gate_m)
                })
            });
            a.pending_near += u32::from(near_pending);
        }
        for (no, n) in users {
            let e = dup_max.entry(no).or_default();
            *e = (*e).max(n.saturating_sub(1));
        }
    }
    let mut counts = R20Counts::default();
    for (k, a) in &acc {
        if a.claimed {
            continue;
        }
        let reports = ix
            .keys
            .get(k)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter(|&&r| run.out.flags.get(r).is_some_and(|f| f & O_TICK == 0))
            .count();
        if reports < MIN_REPORTS {
            counts.short += 1;
        } else if a.near_m <= 9.0 * NM_M {
            counts.near_9nm += 1;
            counts.near_7nm += u64::from(a.near_m <= 7.0 * NM_M);
            let coded = ix
                .keys
                .get(k)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .any(|&r| ix.out.ident.get(r).is_some_and(|&c| c != NONE_CODE));
            counts.near_9nm_coded += u64::from(coded);
            counts.near_7nm_coded += u64::from(coded && a.near_m <= 7.0 * NM_M);
            counts.near_pending_stars += u64::from(a.pending_near * 2 >= a.alive);
        } else {
            counts.away += 1;
        }
    }
    let stars_only = || {
        dup_max
            .iter()
            .filter(|(w, _)| **w < ADS_WHO)
            .map(|(_, n)| *n)
    };
    let dups = StarsDups {
        aircraft: seen_stars.len(),
        aircraft_with_duplicate: stars_only().filter(|&n| n > 0).count(),
        extra_tracks: stars_only().sum(),
        ads_extra_tracks: dup_max
            .iter()
            .filter(|(w, _)| **w >= ADS_WHO)
            .map(|(_, n)| *n)
            .sum(),
    };
    (counts, dups)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(stars: Option<u32>, alt: i32, code: u16) -> Tp {
        Tp {
            lat: 0.0,
            lon: 0.0,
            alt,
            code,
            stars,
            who: 0,
        }
    }

    // REQ: OA-PPB-010
    #[test]
    fn a_claim_is_within_1852_m_and_500_ft() {
        let a = pt(None, 10_000, NONE_CODE);
        assert!(claims(1_852.0, 10_000, NONE_CODE, &a));
        assert!(!claims(1_852.1, 10_000, NONE_CODE, &a));
        assert!(claims(0.0, 10_500, NONE_CODE, &a));
        assert!(claims(0.0, 9_500, NONE_CODE, &a));
        assert!(!claims(0.0, 10_501, NONE_CODE, &a));
        assert!(!claims(0.0, 9_499, NONE_CODE, &a));
        // No altitude on either side: no altitude gate.
        assert!(claims(0.0, NONE_ALT, NONE_CODE, &a));
        assert!(claims(
            0.0,
            20_000,
            NONE_CODE,
            &pt(None, NONE_ALT, NONE_CODE)
        ));
    }

    // REQ: OA-PPB-010
    #[test]
    fn codes_are_compared_for_stars_points_only() {
        let st = pt(Some(7), 10_000, 0o1200);
        assert!(claims(0.0, 10_000, 0o1200, &st));
        assert!(
            !claims(0.0, 10_000, 0o1201, &st),
            "both present and different"
        );
        assert!(claims(0.0, 10_000, NONE_CODE, &st), "a codeless track");
        assert!(claims(0.0, 10_000, 0o1201, &pt(Some(7), 10_000, NONE_CODE)));
        // An ADS-B point is joined on position and altitude alone, as the library does.
        assert!(claims(0.0, 10_000, 0o1201, &pt(None, 10_000, 0o1200)));
    }
}
