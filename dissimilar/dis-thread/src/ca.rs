//! Conflict alert by reachable-occupancy intervals over the horizon (DIS-30 to DIS-36).
//!
//! For a pair, the relative position of the second track from the first is followed over the
//! horizon in 2 s segments. In each segment the pair can occupy the box that holds the relative
//! position at the segment's two ends, widened by the two tracks' position intervals at its end.
//! The pair is in conflict in the segment when that box comes within the horizontal minimum of the
//! origin and, if both altitudes are known, the altitude box comes within the vertical minimum.

use crate::fixed::offset_mm;
use crate::track::Track;
use std::collections::BTreeMap;

/// Horizontal minimum: 5 NM in millimetres.
pub const H_MIN_MM: i64 = 9_260_000;
/// Vertical minimum: 1,000 ft in thousandths of a foot.
pub const V_MIN_MFT: i64 = 1_000_000;
/// The altitude from which a pair's vertical minimum is twice the run's (DIS-30a): 41,300 ft, in
/// thousandths of a foot.
pub const UPPER_FROM_MFT: i64 = 41_300_000;
/// The smallest horizontal minimum a run may be given: 926 m (0.5 NM); below it the value is taken
/// for a unit error.
pub const H_MIN_LOWEST_MM: i64 = 926_000;
/// The largest horizontal minimum a run may be given: 100 km.
pub const H_MIN_HIGHEST_MM: i64 = 100_000_000;
/// The smallest vertical minimum a run may be given: 200 ft.
pub const V_MIN_LOWEST_MFT: i64 = 200_000;
/// The largest vertical minimum a run may be given: 100,000 ft.
pub const V_MIN_HIGHEST_MFT: i64 = 100_000_000;
/// Look-ahead.
pub const HORIZON_MS: i64 = 120_000;
/// Segment length.
pub const STEP_MS: i64 = 2_000;
/// A pair stays open this long after its last cycle in conflict.
pub const HOLD_MS: i64 = 120_000;
/// A pair is shown this long after its last cycle in conflict; the alert is held (it keeps its
/// first cycle) for `HOLD_MS`.
pub const SHOW_HOLD_MS: i64 = 3_000;
/// Pair tests allowed in one cycle.
pub const PAIR_BUDGET: u64 = 524_288;
/// Grid cell, 1.5 degrees in 1e-7 degree.
const CELL_E7: i64 = 15_000_000;

/// One open pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    /// First cycle in conflict of this alert.
    pub first_ms: i64,
    /// Last cycle in conflict.
    pub last_ms: i64,
    /// In conflict in the latest cycle.
    pub now: bool,
    /// Time to the first conflicting segment when the alert opened, ms.
    pub ttl_first_ms: i64,
}

/// What one cycle of the net did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaStats {
    pub tracks_tested: u64,
    pub pairs_considered: u64,
    pub pairs_tested: u64,
    pub pairs_in_conflict: u64,
    /// Pairs in conflict that raise no alert because both aircraft are on the VFR code.
    pub pairs_vfr: u64,
    /// Tracks whose scan was not started because the cycle's budget was spent.
    pub tracks_not_scanned: u64,
    pub incomplete: bool,
    pub opened: u64,
    pub closed: u64,
}

/// The net's state: the open pairs.
pub struct Ca {
    /// Horizontal minimum, mm.
    pub h_min_mm: i64,
    /// Vertical minimum, thousandths of a foot.
    pub v_min_mft: i64,
    pub pairs: BTreeMap<(u32, u32), Pair>,
    pub total_opened: u64,
    pub total_closed: u64,
}

/// Distance gap from the origin to the interval `[lo, hi]`.
fn gap(lo: i64, hi: i64) -> i64 {
    lo.max(-hi).max(0)
}

/// What a pair test needs of a track at the cycle time.
struct Point {
    addr: u32,
    lat_e7: i64,
    lon_e7: i64,
    ve: i64,
    vn: i64,
    alt_mft: Option<i64>,
    vz_mfts: i64,
    age_ms: i64,
    vfr: bool,
    pos_eps: i64,
    vel_eps: i64,
    alt_eps: i64,
    vz_eps_mfts: i64,
    /// [`reaches_upper`] at the cycle time.
    upper: bool,
}

impl Point {
    fn of(t: &Track, now_ms: i64) -> Self {
        let p = t.at(now_ms);
        Self {
            addr: t.addr,
            lat_e7: p.lat_e7,
            lon_e7: p.lon_e7,
            ve: t.ve_mmps,
            vn: t.vn_mmps,
            alt_mft: p.alt_mft,
            vz_mfts: t.vrate_fpm * 1000 / 60,
            age_ms: (now_ms - t.t_ms).max(0),
            vfr: t.on_vfr_code(now_ms),
            pos_eps: t.eps_at(0),
            vel_eps: t.vel_eps_mmps,
            alt_eps: t.alt_eps_at(0),
            vz_eps_mfts: t.vrate_eps_fpm * 1000 / 60,
            upper: reaches_upper(t, (now_ms - t.t_ms).max(0)),
        }
    }

    /// Position interval half-width `dt` ms after the cycle time.
    fn eps(&self, dt: i64) -> i64 {
        self.pos_eps + self.vel_eps * (self.age_ms + dt) / 1000
    }

    fn alt_eps_at(&self, dt: i64) -> i64 {
        self.alt_eps + self.vz_eps_mfts * (self.age_ms + dt) / 1000
    }
}

/// Whether the aircraft can be at or above 41,300 ft within the horizon (DIS-30a): exact, in 1/60
/// thousandths of a foot, as the SPARK thread has it. A rate is not first cut to whole thousandths
/// of a foot a second, which would leave a pair at the edge the smaller minimum.
fn reaches_upper(t: &Track, age_ms: i64) -> bool {
    t.alt_mft.is_some_and(|alt| {
        let alt60 = 60 * (alt + t.vrate_fpm * age_ms / 60);
        let width60 = 60 * t.alt_eps_mft + t.vrate_eps_fpm * age_ms;
        let ahead = (t.vrate_fpm.max(0) + t.vrate_eps_fpm) * HORIZON_MS;
        alt60 + width60 + ahead >= 60 * UPPER_FROM_MFT
    })
}

/// The first conflicting segment of the pair, as its start in ms after now, or `None`.
fn first_conflict(a: &Point, b: &Point, h_min_mm: i64, v_min_mft: i64) -> Option<i64> {
    let (n0, e0) = offset_mm(a.lat_e7, a.lon_e7, b.lat_e7, b.lon_e7);
    let (de, dn) = (b.ve - a.ve, b.vn - a.vn);
    let alt = match (a.alt_mft, b.alt_mft) {
        (Some(x), Some(y)) => Some((y - x, b.vz_mfts - a.vz_mfts)),
        _ => None,
    };
    let v_min_mft = if a.upper || b.upper {
        (2 * v_min_mft).min(V_MIN_HIGHEST_MFT)
    } else {
        v_min_mft
    };
    let h2 = i128::from(h_min_mm) * i128::from(h_min_mm);
    let rel = |t: i64| (e0 + de * t / 1000, n0 + dn * t / 1000);
    let boxed = |t0: i64, t1: i64| {
        let ((x0, y0), (x1, y1)) = (rel(t0), rel(t1));
        let w = a.eps(t1) + b.eps(t1);
        let (xlo, xhi) = (x0.min(x1) - w, x0.max(x1) + w);
        let (ylo, yhi) = (y0.min(y1) - w, y0.max(y1) + w);
        let (gx, gy) = (i128::from(gap(xlo, xhi)), i128::from(gap(ylo, yhi)));
        let horizontal = gx * gx + gy * gy < h2;
        let vertical = match alt {
            None => true,
            Some((z0, vz)) => {
                let (za, zb) = (z0 + vz * t0 / 1000, z0 + vz * t1 / 1000);
                let wz = a.alt_eps_at(t1) + b.alt_eps_at(t1);
                gap(za.min(zb) - wz, za.max(zb) + wz) < v_min_mft
            }
        };
        horizontal && vertical
    };
    // The whole horizon at once: if its box misses, no segment can hit.
    if !boxed(0, HORIZON_MS) {
        return None;
    }
    let mut t = 0;
    while t < HORIZON_MS {
        if boxed(t, t + STEP_MS) {
            return Some(t);
        }
        t += STEP_MS;
    }
    None
}

impl Default for Ca {
    fn default() -> Self {
        Self {
            h_min_mm: H_MIN_MM,
            v_min_mft: V_MIN_MFT,
            pairs: BTreeMap::new(),
            total_opened: 0,
            total_closed: 0,
        }
    }
}

impl Ca {
    pub fn new() -> Self {
        Self::default()
    }

    /// The net with the minima of a run, millimetres and thousandths of a foot; `None` when a value
    /// is outside what a run may be given (DIS-30).
    pub fn with_minima(h_min_mm: i64, v_min_mft: i64) -> Option<Self> {
        ((H_MIN_LOWEST_MM..=H_MIN_HIGHEST_MM).contains(&h_min_mm)
            && (V_MIN_LOWEST_MFT..=V_MIN_HIGHEST_MFT).contains(&v_min_mft))
        .then(|| Self {
            h_min_mm,
            v_min_mft,
            ..Self::default()
        })
    }

    /// Whether an alert of the table is shown at `now_ms`: its pair is in conflict, or was within
    /// the last `SHOW_HOLD_MS`.
    pub fn shown(p: &Pair, now_ms: i64) -> bool {
        p.now || now_ms - p.last_ms < SHOW_HOLD_MS
    }

    /// One cycle at `now_ms` over the tracks. Returns what it did.
    pub fn cycle(&mut self, now_ms: i64, tracks: &BTreeMap<u32, Track>) -> CaStats {
        let mut st = CaStats::default();
        let pts: Vec<Point> = tracks
            .values()
            .filter(|t| t.confirmed && !t.ground)
            .map(|t| Point::of(t, now_ms))
            .collect();
        st.tracks_tested = pts.len() as u64;
        let mut grid: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
        for (i, p) in pts.iter().enumerate() {
            grid.entry((p.lat_e7.div_euclid(CELL_E7), p.lon_e7.div_euclid(CELL_E7)))
                .or_default()
                .push(i);
        }
        let mut hits: Vec<((u32, u32), i64)> = Vec::new();
        for (i, a) in pts.iter().enumerate() {
            if st.pairs_tested >= PAIR_BUDGET {
                st.incomplete = true;
                st.tracks_not_scanned = (pts.len() - i) as u64;
                break;
            }
            let (cy, cx) = (a.lat_e7.div_euclid(CELL_E7), a.lon_e7.div_euclid(CELL_E7));
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let Some(cell) = grid.get(&(cy + dy, cx + dx)) else {
                        continue;
                    };
                    for &j in cell {
                        let Some(b) = pts.get(j) else { continue };
                        if b.addr <= a.addr {
                            continue;
                        }
                        st.pairs_considered += 1;
                        st.pairs_tested += 1;
                        if let Some(ttl) = first_conflict(a, b, self.h_min_mm, self.v_min_mft) {
                            if a.vfr && b.vfr {
                                st.pairs_vfr += 1;
                            } else {
                                hits.push(((a.addr, b.addr), ttl));
                            }
                        }
                    }
                }
            }
        }
        st.pairs_in_conflict = hits.len() as u64 + st.pairs_vfr;
        for p in self.pairs.values_mut() {
            p.now = false;
        }
        for (key, ttl) in hits {
            match self.pairs.get_mut(&key) {
                Some(p) => {
                    p.last_ms = now_ms;
                    p.now = true;
                }
                None => {
                    self.pairs.insert(
                        key,
                        Pair {
                            first_ms: now_ms,
                            last_ms: now_ms,
                            now: true,
                            ttl_first_ms: ttl,
                        },
                    );
                    st.opened += 1;
                    self.total_opened += 1;
                }
            }
        }
        let before = self.pairs.len();
        self.pairs.retain(|_, p| now_ms - p.last_ms < HOLD_MS);
        st.closed = (before - self.pairs.len()) as u64;
        self.total_closed += st.closed;
        st
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::fixed::displace_e7;

    /// A confirmed track with a given position (relative to 30 N 82 W in metres), velocity and altitude.
    fn track(
        addr: u32,
        n_m: i64,
        e_m: i64,
        ve: i64,
        vn: i64,
        alt_ft: Option<i64>,
        vz: i64,
    ) -> Track {
        let (lat, lon) = displace_e7(300_000_000, -820_000_000, n_m * 1000, e_m * 1000);
        let mut t = Track::for_test(addr, lat, lon);
        t.ve_mmps = ve * 1000;
        t.vn_mmps = vn * 1000;
        t.alt_mft = alt_ft.map(|a| a * 1000);
        t.vrate_fpm = vz;
        t
    }

    fn run(tracks: Vec<Track>) -> Ca {
        let map: BTreeMap<u32, Track> = tracks.into_iter().map(|t| (t.addr, t)).collect();
        let mut ca = Ca::new();
        ca.cycle(0, &map);
        ca
    }

    // Derivation: two aircraft on a head-on course 40 NM apart at 232 m/s each close at 464 m/s.
    // 40 NM is 74,080 m; a loss at 5 NM (9,260 m) begins when the gap is 64,820 m less the 6 m of
    // the intervals: after 139.7 s, beyond the 120 s horizon. At 30 NM apart (55,560 m) the loss
    // is at (55,560 - 9,260) / 464 = 99.8 s, inside it.
    // REQ: OA-DIS-008
    #[test]
    fn the_horizon_edge_of_a_head_on_pair() {
        let far = run(vec![
            track(1, 0, 0, 232, 0, Some(35_000), 0),
            track(2, 0, 74_080, -232, 0, Some(35_000), 0),
        ]);
        assert!(far.pairs.is_empty());
        let near = run(vec![
            track(1, 0, 0, 232, 0, Some(35_000), 0),
            track(2, 0, 55_560, -232, 0, Some(35_000), 0),
        ]);
        assert_eq!(near.pairs.len(), 1);
        let p = near.pairs[&(1, 2)];
        assert!(
            p.ttl_first_ms >= 98_000 && p.ttl_first_ms <= 100_000,
            "{}",
            p.ttl_first_ms
        );
    }

    // Derivation: a pair 1,000 ft apart exactly is not in conflict (strict); one foot less is.
    // The pair is level and 3 km abeam, so only the vertical term decides. The intervals are zeroed
    // here, so the edge is the minimum itself.
    // REQ: OA-DIS-008
    #[test]
    fn the_vertical_minimum_is_strict() {
        let mut a = track(1, 0, 0, 0, 0, Some(35_000), 0);
        let mut b = track(2, 0, 5_000, 0, 0, Some(36_000), 0);
        a.no_intervals();
        b.no_intervals();
        assert!(run(vec![a.clone(), b.clone()]).pairs.is_empty());
        b.alt_mft = Some(35_999_000);
        assert_eq!(run(vec![a, b]).pairs.len(), 1);
    }

    // Derivation: a pair level 1,500 ft apart is clear by 1,000 ft. It is in conflict by 2,000 ft once
    // one of the two is at 41,300 ft, either one, and not with that one a foot under it. The intervals
    // are zeroed, so the edge is the altitude itself. A climb of 1,000 ft a minute takes an aircraft
    // at 39,500 ft to 41,500 ft within the 120 s.
    // REQ: OA-DIS-008
    #[test]
    fn a_pair_at_fl_410_is_held_to_two_thousand_feet() {
        let pair = |high_ft: i64, low_ft: i64, climb: i64| {
            let mut a = track(1, 0, 0, 0, 0, Some(low_ft), 0);
            let mut b = track(2, 0, 5_000, 0, 0, Some(high_ft), climb);
            a.no_intervals();
            b.no_intervals();
            let low_first = run(vec![a.clone(), b.clone()]).pairs.len();
            (a.addr, b.addr) = (2, 1);
            assert_eq!(run(vec![a, b]).pairs.len(), low_first);
            low_first
        };
        assert_eq!(pair(36_500, 35_000, 0), 0);
        assert_eq!(pair(41_300, 39_800, 0), 1);
        assert_eq!(pair(41_299, 39_799, 0), 0);
        assert_eq!(pair(43_500, 41_600, 0), 1);
        assert_eq!(pair(39_500, 38_000, 1_000), 1);
    }

    // Derivation: a run given 300 ft holds 600 ft above 41,300 ft, so 500 ft apart is a conflict there and
    // not below. Two aircraft at FL 410 and FL 430, 2,000 ft apart as they are to be, stay clear with
    // the intervals of level aircraft (250 ft each at the horizon); by 2,000 ft they would not.
    // REQ: OA-DIS-008
    #[test]
    fn a_run_of_smaller_minima_is_doubled_above_fl_410_too() {
        let open = |low_ft: i64, high_ft: i64, exact: bool| {
            let mut a = track(1, 0, 0, 0, 0, Some(low_ft), 0);
            let mut b = track(2, 0, 5_000, 0, 0, Some(high_ft), 0);
            if exact {
                a.no_intervals();
                b.no_intervals();
            }
            let tracks = [a, b].into_iter().map(|t| (t.addr, t)).collect();
            let mut ca = Ca::with_minima(H_MIN_MM, 300_000).unwrap();
            ca.cycle(0, &tracks);
            ca.pairs.len()
        };
        assert_eq!(open(43_000, 43_500, true), 1);
        assert_eq!(open(43_000, 43_600, true), 0);
        assert_eq!(open(39_000, 39_500, true), 0);
        assert_eq!(open(41_000, 43_000, false), 0);
    }

    // Derivation: at 40,850 ft climbing 100 ft a minute, age zero, the altitude 120 s on is 41,050 ft
    // and its interval there 250 ft (50 ft and 100 ft a minute): 41,300 ft exactly, which reaches it.
    // A thousandth of a foot lower does not. The SPARK thread's test has the same numbers.
    // REQ: OA-DIS-008
    #[test]
    fn a_climb_that_just_reaches_41_300_ft_reaches_it() {
        let reaches = |alt_mft: i64| {
            let mut t = track(1, 0, 0, 0, 0, None, 100);
            t.alt_mft = Some(alt_mft);
            (t.alt_eps_mft, t.vrate_eps_fpm) = (50_000, 100);
            reaches_upper(&t, 0)
        };
        assert!(reaches(40_850_000));
        assert!(!reaches(40_849_999));
    }

    // Derivation: a pair stationary 9,262 m apart is clear and at 9,258 m it is in conflict (the
    // minimum is 9,260 m; the intervals are zeroed so the edge is the minimum). Longitude is
    // rounded to 1e-7 degree, about a centimetre.
    // REQ: OA-DIS-008
    #[test]
    fn the_horizontal_minimum_is_strict() {
        let mut a = track(1, 0, 0, 0, 0, Some(35_000), 0);
        let mut b = track(2, 0, 9_260, 0, 0, Some(35_000), 0);
        a.no_intervals();
        b.no_intervals();
        let mut c = b.clone();
        let (lat, lon) = displace_e7(300_000_000, -820_000_000, 0, 9_262_000);
        c.lat_e7 = lat;
        c.lon_e7 = lon;
        assert!(run(vec![a.clone(), c]).pairs.is_empty());
        let mut d = b.clone();
        let (lat, lon) = displace_e7(300_000_000, -820_000_000, 0, 9_258_000);
        d.lat_e7 = lat;
        d.lon_e7 = lon;
        assert_eq!(run(vec![a, d]).pairs.len(), 1);
    }

    // Derivation: with one altitude missing the pair is tested horizontally only, so a head-on pair
    // that would be cleared by a vertical gap of 5,000 ft alerts when one altitude is unknown.
    // REQ: OA-DIS-008
    #[test]
    fn a_missing_altitude_never_hides_a_conflict() {
        let known = run(vec![
            track(1, 0, 0, 232, 0, Some(30_000), 0),
            track(2, 0, 40_000, -232, 0, Some(35_000), 0),
        ]);
        assert!(known.pairs.is_empty());
        let missing = run(vec![
            track(1, 0, 0, 232, 0, Some(30_000), 0),
            track(2, 0, 40_000, -232, 0, None, 0),
        ]);
        assert_eq!(missing.pairs.len(), 1);
    }

    // Derivation: a pair that closes vertically alerts: one climbs 2,000 ft/min from 33,000 ft and
    // one is level at 35,000 ft over the same point; the vertical gap closes below 1,000 ft after
    // 30 s (gap 2,000 - 1,000 ft); the two altitude intervals (100 ft, growing with the rate
    // interval) bring it a few seconds earlier.
    // REQ: OA-DIS-008
    #[test]
    fn a_vertical_closure_alerts() {
        let ca = run(vec![
            track(1, 0, 0, 0, 0, Some(33_000), 2_000),
            track(2, 0, 3_000, 0, 0, Some(35_000), 0),
        ]);
        assert_eq!(ca.pairs.len(), 1);
        let p = ca.pairs[&(1, 2)];
        assert!(
            (20_000..=32_000).contains(&p.ttl_first_ms),
            "{}",
            p.ttl_first_ms
        );
    }

    // Derivation: a pair in conflict at 0 s and again at 110 s is one alert from 0 s; after its last
    // conflict at 110 s it stays open until 120 s later: open at 229,999 ms, closed at 230,000 ms; a
    // conflict after that is a new alert.
    // REQ: OA-DIS-009
    #[test]
    fn the_hold_edge_and_continuation() {
        let hit = vec![
            track(1, 0, 0, 0, 0, Some(35_000), 0),
            track(2, 0, 3_000, 0, 0, Some(35_000), 0),
        ];
        let map: BTreeMap<u32, Track> = hit.into_iter().map(|t| (t.addr, t)).collect();
        let apart = {
            let t1 = track(1, 0, 0, 0, 0, Some(35_000), 0);
            let t2 = track(2, 0, 200_000, 0, 0, Some(35_000), 0);
            [t1, t2]
                .into_iter()
                .map(|t| (t.addr, t))
                .collect::<BTreeMap<u32, Track>>()
        };
        let mut ca = Ca::new();
        ca.cycle(0, &map);
        assert_eq!(ca.total_opened, 1);
        ca.cycle(100_000, &apart);
        assert!(!ca.pairs[&(1, 2)].now);
        let again = ca.cycle(110_000, &map);
        assert_eq!(again.opened, 0);
        assert_eq!(ca.pairs[&(1, 2)].first_ms, 0);
        ca.cycle(229_999, &apart);
        assert_eq!(ca.pairs.len(), 1);
        let end = ca.cycle(230_000, &apart);
        assert_eq!(end.closed, 1);
        assert!(ca.pairs.is_empty());
        ca.cycle(230_001, &map);
        assert_eq!(ca.total_opened, 2);
    }

    // Derivation: tentative tracks and tracks on the ground take no part: the same pair that alerts
    // when airborne and confirmed does not when one is on the ground or tentative.
    // REQ: OA-DIS-008
    #[test]
    fn only_confirmed_airborne_tracks_are_tested() {
        let a = track(1, 0, 0, 0, 0, Some(35_000), 0);
        let b = track(2, 0, 3_000, 0, 0, Some(35_000), 0);
        assert_eq!(run(vec![a.clone(), b.clone()]).pairs.len(), 1);
        let mut g = b.clone();
        g.ground = true;
        assert!(run(vec![a.clone(), g]).pairs.is_empty());
        let mut t = b;
        t.confirmed = false;
        assert!(run(vec![a, t]).pairs.is_empty());
    }

    // Derivation: grid cells are 1.5 degrees; a pair 20 km apart that straddles a cell edge is still
    // found, because the eight neighbours are searched.
    // REQ: OA-DIS-008
    #[test]
    fn a_pair_across_a_cell_edge_is_found() {
        let mut a = track(1, 0, 0, 0, 0, Some(35_000), 0);
        let mut b = track(2, 0, 3_000, 0, 0, Some(35_000), 0);
        a.lat_e7 = 299_999_000;
        b.lat_e7 = 300_001_000;
        a.lon_e7 = -810_000_500;
        b.lon_e7 = -809_999_500;
        assert_eq!(run(vec![a, b]).pairs.len(), 1);
    }

    // Derivation: the head-on pair of the horizon test, 30 NM apart and closing, level: it alerts.
    // With both aircraft on code 1200 it raises no alert and is counted as left out; with one on
    // 1200 and the other on another code, or with no code, it alerts as before.
    // REQ: OA-DIS-021
    #[test]
    fn a_pair_both_on_the_vfr_code_raises_no_alert() {
        let pair = |ca: Option<u16>, cb: Option<u16>| {
            let mut a = track(1, 0, 0, 232, 0, Some(35_000), 0);
            let mut b = track(2, 0, 55_560, -232, 0, Some(35_000), 0);
            if let Some(c) = ca {
                a.set_code(c, 0);
            }
            if let Some(c) = cb {
                b.set_code(c, 0);
            }
            let map: BTreeMap<u32, Track> = [a, b].into_iter().map(|t| (t.addr, t)).collect();
            let mut net = Ca::new();
            let st = net.cycle(0, &map);
            (net.pairs.len(), st)
        };
        let (open, st) = pair(Some(1200), Some(1200));
        assert_eq!((open, st.pairs_vfr, st.pairs_in_conflict), (0, 1, 1));
        assert_eq!(pair(Some(1200), Some(2000)).0, 1);
        assert_eq!(pair(Some(1200), None).0, 1);
        assert_eq!(pair(None, None).0, 1);
        assert_eq!(pair(Some(1200), Some(1200)).1.opened, 0);
    }

    // Derivation: a code older than 36 s is not a code: a pair both given 1200 at 0 s is left out
    // at 36,000 ms and alerts at 36,001 ms, when neither code counts any more.
    // REQ: OA-DIS-021
    #[test]
    fn the_code_of_a_pair_expires_after_36_s() {
        let mk = || {
            let mut a = track(1, 0, 0, 0, 0, Some(35_000), 0);
            let mut b = track(2, 0, 3_000, 0, 0, Some(35_000), 0);
            a.set_code(1200, 0);
            b.set_code(1200, 0);
            [a, b]
                .into_iter()
                .map(|t| (t.addr, t))
                .collect::<BTreeMap<u32, Track>>()
        };
        let mut net = Ca::new();
        net.cycle(36_000, &mk());
        assert!(net.pairs.is_empty());
        net.cycle(36_001, &mk());
        assert_eq!(net.pairs.len(), 1);
    }

    // Derivation: an alert is shown while its pair is in conflict and for 3 s after the last cycle in
    // conflict, the 3 s edge exclusive: last in conflict at 10,000 ms, it is shown at 12,999 ms and
    // not at 13,000 ms; in conflict now it is shown whatever its last time says.
    // REQ: OA-DIS-022
    #[test]
    fn an_alert_is_shown_for_3_s_after_the_last_cycle_in_conflict() {
        let p = Pair {
            first_ms: 4_000,
            last_ms: 10_000,
            now: false,
            ttl_first_ms: 0,
        };
        assert!(Ca::shown(&p, 12_999));
        assert!(!Ca::shown(&p, 13_000));
        assert!(Ca::shown(&Pair { now: true, ..p }, 99_000));
    }

    // Derivation: a pair 2 NM apart (3,704 m), level, is in conflict at the default minima (5 NM) and
    // clear at 1,300 m; a pair 600 ft apart is in conflict at 1,000 ft and clear at 300 ft. The
    // intervals are zeroed, so the minima alone decide.
    // REQ: OA-DIS-023
    #[test]
    fn the_minima_of_a_run_decide_the_pair() {
        let level = |h: i64, v: i64, apart_m: i64, dz_ft: i64| {
            let mut a = track(1, 0, 0, 0, 0, Some(35_000), 0);
            let mut b = track(2, 0, apart_m, 0, 0, Some(35_000 + dz_ft), 0);
            a.no_intervals();
            b.no_intervals();
            let map: BTreeMap<u32, Track> = [a, b].into_iter().map(|t| (t.addr, t)).collect();
            let mut net = Ca::with_minima(h * 1000, v * 1000).unwrap();
            net.cycle(0, &map);
            net.pairs.len()
        };
        assert_eq!(level(9_260, 1_000, 3_704, 0), 1);
        assert_eq!(level(1_300, 1_000, 3_704, 0), 0);
        assert_eq!(level(9_260, 1_000, 3_704, 600), 1);
        assert_eq!(level(9_260, 300, 3_704, 600), 0);
        assert_eq!(level(1_300, 300, 1_000, 200), 1);
    }

    // Derivation: a run may be given 926 m to 100 km horizontally and 200 to 100,000 ft vertically
    // (the values the main alert accepts); a value outside is refused, as one a unit mix-up
    // (feet or miles typed as metres) would give.
    // REQ: OA-DIS-023
    #[test]
    fn minima_outside_the_range_are_refused() {
        assert!(Ca::with_minima(926_000, 200_000).is_some());
        assert!(Ca::with_minima(100_000_000, 100_000_000).is_some());
        assert!(Ca::with_minima(925_999, 1_000_000).is_none());
        assert!(Ca::with_minima(100_000_001, 1_000_000).is_none());
        assert!(Ca::with_minima(9_260_000, 199_999).is_none());
        assert!(Ca::with_minima(9_260_000, 100_000_001).is_none());
        let d = Ca::new();
        assert_eq!((d.h_min_mm, d.v_min_mft), (H_MIN_MM, V_MIN_MFT));
    }
}
