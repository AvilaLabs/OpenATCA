//! `grade-day`, the first part: our tracks against the STDDS tracks of the same day
//! (docs/design/FRESH_DAY.md, "How STDDS tracks are matched to ours" and "Explained").
//!
//! Matching is by Mode S address when the STDDS record has one and our session has a track of that
//! address, with our position at the record's time interpolated between our two updates around
//! it; a record with no address is matched to our nearest track within the gate. The gates and
//! thresholds are the fixed ones of the design page: a gate of 1 NM, and a gross difference is a
//! position more than 1 NM, a speed more than 20 kt or a track angle more than 15 degrees apart
//! (the track angle only when both speeds are over 50 kt). Altitude is compared above FL180 only.
//! The gross-difference threshold finds differences; accuracy is reported separately as
//! distributions on the independent set, the records whose `adsb` flag is false.

use crate::stdds_extract::Track;
use std::collections::HashMap;

pub const GATE_NM: f64 = 1.0;
pub const POSITION_NM: f64 = 1.0;
pub const SPEED_KT: f64 = 20.0;
pub const TRACK_DEG: f64 = 15.0;
pub const TRACK_MIN_KT: f64 = 50.0;
pub const FL180_FT: i32 = 18_000;
pub const MMPS_PER_KT: f64 = 514.444;
/// What the track file holds for a speed the tracker did not publish as known (`i32::MIN`, the
/// presentation frame's not-provided value; OA-TRK-453): the track has no speed to set against a
/// record's.
pub const SPEED_NOT_PROVIDED: i32 = i32::MIN;

/// One of our tracks at one update. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Own {
    pub time_ns: i64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub alt_ft: i32,
    pub east_mmps: i32,
    pub north_mmps: i32,
}

/// Nautical miles between two points (equirectangular, good to a few metres over a nautical
/// mile and used only for gates and thresholds of that size).
pub fn distance_nm(a: (i32, i32), b: (i32, i32)) -> f64 {
    let lat = f64::from(a.0) * 1e-7;
    let dy = (f64::from(b.0) - f64::from(a.0)) * 1e-7 * 60.0;
    let dx = (f64::from(b.1) - f64::from(a.1)) * 1e-7 * 60.0 * lat.to_radians().cos();
    dx.hypot(dy)
}

/// Our position at `t_ns` between two updates; the nearer one's fix outside them.
pub fn interpolate(prev: &Own, next: &Own, t_ns: i64) -> Own {
    let span = next.time_ns - prev.time_ns;
    if span <= 0 || t_ns <= prev.time_ns {
        return *prev;
    }
    if t_ns >= next.time_ns {
        return *next;
    }
    let f = (t_ns - prev.time_ns) as f64 / span as f64;
    let mix = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * f).round() as i32;
    // A speed one end does not provide is not provided between them (OA-TRK-453).
    let mix_speed = |a: i32, b: i32| {
        if a == SPEED_NOT_PROVIDED || b == SPEED_NOT_PROVIDED {
            SPEED_NOT_PROVIDED
        } else {
            mix(a, b)
        }
    };
    Own {
        time_ns: t_ns,
        lat_e7: mix(prev.lat_e7, next.lat_e7),
        lon_e7: mix(prev.lon_e7, next.lon_e7),
        alt_ft: mix(prev.alt_ft, next.alt_ft),
        east_mmps: mix_speed(prev.east_mmps, next.east_mmps),
        north_mmps: mix_speed(prev.north_mmps, next.north_mmps),
    }
}

/// Speed in knots and track angle in degrees (0 north, clockwise) of an east and north velocity.
pub fn speed_track(east: f64, north: f64) -> (f64, f64) {
    let speed = east.hypot(north);
    let track = east.atan2(north).to_degrees().rem_euclid(360.0);
    (speed, track)
}

/// The smallest angle between two bearings, degrees.
pub fn angle_between(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// What differed between a record and our track. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Diff {
    pub position_nm: f64,
    pub speed_kt: Option<f64>,
    pub track_deg: Option<f64>,
    pub altitude_ft: Option<i32>,
}

/// The ground speeds, reference then ours, in knots; none when the record has no velocity.
pub fn speeds_kt(r: &Track, own: &Own) -> Option<(f64, f64)> {
    let (x, y) = (r.vx_e2?, r.vy_e2?);
    if own.east_mmps == SPEED_NOT_PROVIDED || own.north_mmps == SPEED_NOT_PROVIDED {
        return None;
    }
    let theirs = speed_track(f64::from(x) * 0.01, f64::from(y) * 0.01).0;
    let ours = speed_track(
        f64::from(own.east_mmps) / MMPS_PER_KT,
        f64::from(own.north_mmps) / MMPS_PER_KT,
    )
    .0;
    Some((theirs, ours))
}

/// The difference of STDDS record `r` from our track `own` at its time.
pub fn compare(r: &Track, own: &Own) -> Diff {
    let position_nm = distance_nm((r.lat_e7, r.lon_e7), (own.lat_e7, own.lon_e7));
    let ours = speed_track(
        f64::from(own.east_mmps) / MMPS_PER_KT,
        f64::from(own.north_mmps) / MMPS_PER_KT,
    );
    let theirs = match (r.vx_e2, r.vy_e2) {
        (Some(x), Some(y))
            if own.east_mmps != SPEED_NOT_PROVIDED && own.north_mmps != SPEED_NOT_PROVIDED =>
        {
            Some(speed_track(f64::from(x) * 0.01, f64::from(y) * 0.01))
        }
        _ => None,
    };
    let (speed_kt, track_deg) = match theirs {
        Some(t) => (
            Some((t.0 - ours.0).abs()),
            (t.0 > TRACK_MIN_KT && ours.0 > TRACK_MIN_KT).then(|| angle_between(t.1, ours.1)),
        ),
        None => (None, None),
    };
    let altitude_ft = match r.alt_ft {
        Some(a) if a >= FL180_FT && own.alt_ft >= FL180_FT => Some((a - own.alt_ft).abs()),
        _ => None,
    };
    Diff {
        position_nm,
        speed_kt,
        track_deg,
        altitude_ft,
    }
}

/// Whether a difference is a gross one by the fixed thresholds.
pub fn gross(d: &Diff) -> bool {
    d.position_nm > POSITION_NM
        || d.speed_kt.is_some_and(|s| s > SPEED_KT)
        || d.track_deg.is_some_and(|t| t > TRACK_DEG)
}

/// Nearest-rank percentile of a sorted list.
pub fn percentile(sorted: &[f64], p: usize) -> f64 {
    sorted
        .get((sorted.len().saturating_sub(1)) * p / 100)
        .copied()
        .unwrap_or(0.0)
}

/// The two states of one address across the update before and the update at or after a time.
#[derive(Clone, Copy)]
struct Pair {
    addr: u32,
    prev: Own,
    next: Own,
}

/// A listed gross difference: record time (ms), address, track number, independent, the difference.
pub type Listed = (i64, Option<u32>, Option<u32>, bool, Diff);

/// The totals of a grading. A7.2: cold struct.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub records: u64,
    pub in_coverage: u64,
    pub matched_by_address: u64,
    pub matched_by_gate: u64,
    /// In coverage with no track of ours to match.
    pub unmatched: u64,
    pub independent: u64,
    pub gross: u64,
    pub position_nm: Vec<f64>,
    pub speed_kt: Vec<f64>,
    pub track_deg: Vec<f64>,
    pub altitude_ft: Vec<f64>,
    /// The independent set's own distributions.
    pub ind_position_nm: Vec<f64>,
    pub ind_speed_kt: Vec<f64>,
    pub ind_track_deg: Vec<f64>,
    pub ind_altitude_ft: Vec<f64>,
    /// The gross differences, up to a list limit: time, address, track number, independent, diff.
    pub differences: Vec<Listed>,
}

impl Totals {
    /// Adds the totals of another part of the records.
    pub fn absorb(&mut self, o: Totals) {
        for (a, b) in [
            (&mut self.records, o.records),
            (&mut self.in_coverage, o.in_coverage),
            (&mut self.matched_by_address, o.matched_by_address),
            (&mut self.matched_by_gate, o.matched_by_gate),
            (&mut self.unmatched, o.unmatched),
            (&mut self.independent, o.independent),
            (&mut self.gross, o.gross),
        ] {
            *a += b;
        }
        for (a, b) in [
            (&mut self.position_nm, o.position_nm),
            (&mut self.speed_kt, o.speed_kt),
            (&mut self.track_deg, o.track_deg),
            (&mut self.altitude_ft, o.altitude_ft),
            (&mut self.ind_position_nm, o.ind_position_nm),
            (&mut self.ind_speed_kt, o.ind_speed_kt),
            (&mut self.ind_track_deg, o.ind_track_deg),
            (&mut self.ind_altitude_ft, o.ind_altitude_ft),
        ] {
            a.extend(b);
        }
        let room = MAX_LISTED.saturating_sub(self.differences.len());
        self.differences
            .extend(o.differences.into_iter().take(room));
    }
}

/// The most gross differences kept in the list.
pub const MAX_LISTED: usize = 5_000;

/// What became of one record in coverage, for a caller that explains the differences (the
/// shadow comparison, docs/design/SHADOW_COMPARISON.md). A7.2: cold struct.
#[derive(Clone, Copy, Debug)]
pub enum Outcome<'a> {
    /// No track of ours to set it against; `by_address` is true when the record names an address.
    Unmatched { record: &'a Track, by_address: bool },
    /// Set against our track at the record's time.
    Matched {
        record: &'a Track,
        own: Own,
        diff: Diff,
        by_address: bool,
        /// The address of the track of ours the record was set against.
        ours_addr: u32,
        gross: bool,
    },
}

/// Grades `records` (any order) against `frames`: for each update the time in ns and the tracks
/// of that update with their addresses, in time order.
pub fn grade(
    records: &mut [Track],
    frames: impl IntoIterator<Item = (i64, Vec<(u32, Own)>)>,
) -> Totals {
    grade_with(records, frames, &mut |_| {})
}

/// [`grade`], telling `observer` the outcome of every record in coverage as it is graded.
pub fn grade_with(
    records: &mut [Track],
    frames: impl IntoIterator<Item = (i64, Vec<(u32, Own)>)>,
    observer: &mut dyn FnMut(Outcome<'_>),
) -> Totals {
    let mut totals = Totals::default();
    // Stable, so records of one time keep the order they were read in, whatever else is given.
    records.sort_by_key(|r| r.time_ms);
    let mut at = 0usize;
    let mut live: HashMap<u32, Pair> = HashMap::new();
    let mut previous: Option<i64> = None;
    for frame in frames {
        // Records between the previous update and this one are graded against the pair around them.
        let t_prev = previous.unwrap_or(i64::MIN);
        for (addr, own) in &frame.1 {
            let prev = live
                .get(addr)
                .map(|p| p.next)
                .filter(|n| n.time_ns == t_prev);
            live.insert(
                *addr,
                Pair {
                    addr: *addr,
                    prev: prev.unwrap_or(*own),
                    next: *own,
                },
            );
        }
        live.retain(|_, p| p.next.time_ns == frame.0);
        while let Some(r) = records.get(at) {
            let t_ns = r.time_ms.saturating_mul(1_000_000);
            if t_ns >= frame.0 {
                break;
            }
            at += 1;
            totals.records += 1;
            if previous.is_none() {
                continue;
            }
            totals.in_coverage += 1;
            grade_one(&mut totals, r, t_ns, &live, observer);
        }
        previous = Some(frame.0);
    }
    totals
}

fn grade_one(
    totals: &mut Totals,
    r: &Track,
    t_ns: i64,
    live: &HashMap<u32, Pair>,
    observer: &mut dyn FnMut(Outcome<'_>),
) {
    let address = r.addr.filter(|a| *a != 0);
    let (pair, how_address) = match address {
        // A record with an address is ours only if our session has a track of that address.
        Some(a) => (live.get(&a).copied(), true),
        None => {
            // The nearest track of ours within the gate.
            let near = live
                .values()
                .map(|p| {
                    (
                        distance_nm((r.lat_e7, r.lon_e7), (p.next.lat_e7, p.next.lon_e7)),
                        *p,
                    )
                })
                .filter(|(d, _)| *d <= GATE_NM)
                .min_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0));
            (near.map(|n| n.1), false)
        }
    };
    let Some(pair) = pair else {
        totals.unmatched += 1;
        observer(Outcome::Unmatched {
            record: r,
            by_address: how_address,
        });
        return;
    };
    if how_address {
        totals.matched_by_address += 1;
    } else {
        totals.matched_by_gate += 1;
    }
    let own = interpolate(&pair.prev, &pair.next, t_ns);
    let d = compare(r, &own);
    let independent = r.adsb == Some(false);
    totals.position_nm.push(d.position_nm);
    if independent {
        totals.independent += 1;
        totals.ind_position_nm.push(d.position_nm);
    }
    for (v, all, ind) in [
        (d.speed_kt, &mut totals.speed_kt, &mut totals.ind_speed_kt),
        (
            d.track_deg,
            &mut totals.track_deg,
            &mut totals.ind_track_deg,
        ),
        (
            d.altitude_ft.map(f64::from),
            &mut totals.altitude_ft,
            &mut totals.ind_altitude_ft,
        ),
    ] {
        if let Some(v) = v {
            all.push(v);
            if independent {
                ind.push(v);
            }
        }
    }
    observer(Outcome::Matched {
        record: r,
        own,
        diff: d,
        by_address: how_address,
        ours_addr: pair.addr,
        gross: gross(&d),
    });
    if gross(&d) {
        totals.gross += 1;
        if totals.differences.len() < MAX_LISTED {
            totals
                .differences
                .push((r.time_ms, r.addr, r.track_num, independent, d));
        }
    }
}

/// The text report of a grading.
pub fn report(t: &mut Totals) -> String {
    let mut out = format!(
        "records {} in coverage {} matched by address {} by gate {} unmatched {} independent (adsb false) {} gross differences {}\n",
        t.records, t.in_coverage, t.matched_by_address, t.matched_by_gate, t.unmatched, t.independent, t.gross
    );
    out.push_str("set\tmeasure\tcount\tp50\tp95\tp99\tmax\n");
    let sets: [(&str, &mut Vec<f64>, &str); 8] = [
        ("all", &mut t.position_nm, "position NM"),
        ("all", &mut t.speed_kt, "speed kt"),
        ("all", &mut t.track_deg, "track deg"),
        ("all", &mut t.altitude_ft, "altitude ft (FL180 and up)"),
        ("independent", &mut t.ind_position_nm, "position NM"),
        ("independent", &mut t.ind_speed_kt, "speed kt"),
        ("independent", &mut t.ind_track_deg, "track deg"),
        (
            "independent",
            &mut t.ind_altitude_ft,
            "altitude ft (FL180 and up)",
        ),
    ];
    for (set, values, name) in sets {
        values.sort_unstable_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
        out.push_str(&format!(
            "{set}\t{name}\t{}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\n",
            values.len(),
            percentile(values, 50),
            percentile(values, 95),
            percentile(values, 99),
            values.last().copied().unwrap_or(0.0)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(t_s: i64, lat: i32, lon: i32, east_kt: f64) -> Own {
        Own {
            time_ns: t_s * 1_000_000_000,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: 35_000,
            east_mmps: (east_kt * MMPS_PER_KT) as i32,
            north_mmps: 0,
        }
    }

    fn rec(t_s: i64, lat: i32, lon: i32, addr: Option<u32>, adsb: bool) -> Track {
        Track {
            time_ms: t_s * 1000,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: Some(35_000),
            vx_e2: Some(40_000),
            vy_e2: Some(0),
            vvert: None,
            addr,
            track_num: Some(1),
            beacon: None,
            adsb: Some(adsb),
            src: *b"JAX\0",
        }
    }

    // REQ: OA-REG-097
    #[test]
    fn a_minute_of_latitude_is_a_nautical_mile_and_bearings_wrap() {
        assert!(
            (distance_nm((300_000_000, -800_000_000), (300_166_667, -800_000_000)) - 1.0).abs()
                < 1e-3
        );
        assert!((angle_between(359.0, 1.0) - 2.0).abs() < 1e-9);
        let (s, t) = speed_track(0.0, 100.0);
        assert!((s - 100.0).abs() < 1e-9 && t.abs() < 1e-9);
        let (_, t) = speed_track(-100.0, 0.0);
        assert!((t - 270.0).abs() < 1e-9);
    }

    // REQ: OA-TRK-453
    #[test]
    fn a_speed_the_track_does_not_provide_is_not_compared_and_stays_unprovided_between_updates() {
        let r = rec(0, 300_000_000, -800_000_000, Some(1), false);
        let mut o = own(0, 300_000_000, -800_000_000, 400.0);
        o.east_mmps = SPEED_NOT_PROVIDED;
        o.north_mmps = SPEED_NOT_PROVIDED;
        let d = compare(&r, &o);
        assert_eq!((d.speed_kt, d.track_deg), (None, None));
        assert!(!gross(&d));
        let known = own(1_000_000_000, 300_000_000, -800_000_000, 400.0);
        let mid = interpolate(&o, &known, 500_000_000);
        assert_eq!(
            (mid.east_mmps, mid.north_mmps),
            (SPEED_NOT_PROVIDED, SPEED_NOT_PROVIDED)
        );
        let both = interpolate(&known, &known, 500_000_000);
        assert_eq!(both.east_mmps, known.east_mmps);
    }

    // REQ: OA-REG-097
    #[test]
    fn the_thresholds_are_the_fixed_ones_and_the_track_needs_both_speeds_over_50_kt() {
        let r = rec(0, 300_000_000, -800_000_000, Some(1), false);
        let mut o = own(0, 300_000_000, -800_000_000, 400.0);
        assert!(!gross(&compare(&r, &o)));
        // 21 kt slower is gross, 19 is not.
        o.east_mmps = (379.0 * MMPS_PER_KT) as i32;
        assert!(gross(&compare(&r, &o)));
        o.east_mmps = (381.0 * MMPS_PER_KT) as i32;
        assert!(!gross(&compare(&r, &o)));
        // A slow aircraft's track angle is not compared.
        let mut slow = rec(0, 300_000_000, -800_000_000, Some(1), false);
        slow.vx_e2 = Some(0);
        slow.vy_e2 = Some(3_000);
        let mut o2 = own(0, 300_000_000, -800_000_000, 30.0);
        o2.east_mmps = (30.0 * MMPS_PER_KT) as i32;
        o2.north_mmps = 0;
        assert_eq!(compare(&slow, &o2).track_deg, None);
        // A position 1.2 NM off is gross.
        let far = rec(0, 300_200_000, -800_000_000, Some(1), false);
        assert!(gross(&compare(
            &far,
            &own(0, 300_000_000, -800_000_000, 400.0)
        )));
    }

    // REQ: OA-REG-097
    #[test]
    fn a_record_is_graded_against_our_position_interpolated_between_the_updates_around_it() {
        // Our track moves east 0.0001 degree a second; the record is 2.5 s in, on the line.
        let frames: Vec<(i64, Vec<(u32, Own)>)> = (0..6)
            .map(|s| {
                (
                    s * 1_000_000_000,
                    vec![(
                        7,
                        own(s, 300_000_000, -800_000_000 + (s as i32) * 1000, 400.0),
                    )],
                )
            })
            .collect();
        let mut records = vec![
            rec(2, 300_000_000, -800_000_000 + 2_500, Some(7), false),
            rec(3, 300_000_000, -800_000_000 + 3_000, Some(7), true),
            rec(4, 300_100_000, -800_000_000, None, false),
            rec(4, 300_000_000, -800_000_000 + 4_000, Some(99), false),
        ];
        let mut t = grade(&mut records, frames);
        assert_eq!(
            (t.matched_by_address, t.matched_by_gate, t.unmatched),
            (2, 1, 1)
        );
        assert_eq!(t.independent, 2);
        assert!(t.position_nm.iter().all(|d| *d < 0.01 || *d > 0.5));
        let text = report(&mut t);
        assert!(text.contains("independent\tposition NM\t2"), "{text}");
    }
}
