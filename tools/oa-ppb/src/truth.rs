//! The ADS-B reports of a capture as truth for an incident replay: where an aircraft was at a
//! time, how close two aircraft came, and which aircraft a name or address means. Shell (B1, B3):
//! reads a capture and decides nothing about alerting.

use crate::reader::{AdsReport, FlightPoint};
use oa_track::radar::NONE_ALT;
use std::collections::BTreeMap;

/// Nanoseconds in a second.
pub const NS: i64 = 1_000_000_000;
/// Two ADS-B reports of one aircraft further apart than this are not joined into a position
/// between them (the same 10 s as OA-PPB-008, widened by two seconds for a missed report).
pub const MAX_GAP_NS: i64 = 12 * NS;
/// A time outside such a pair takes the nearest report only when it is this near.
pub const NEAREST_NS: i64 = 3 * NS;
/// Mean radius of the sphere distances are measured on, metres (as `score`).
const EARTH_R_M: f64 = 6_371_008.8;
/// An aircraft moves when it covers this many metres a second over ten seconds (as OA-PPB-008).
const MOVING_MPS: f64 = 25.0;
/// Side of a cell of the grid the whole-file search of close pairs uses, degrees.
const GRID_DEG: f64 = 0.2;

/// Where an aircraft was. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Barometric altitude, feet, when the reports carry one.
    pub alt_ft: Option<f64>,
}

/// How close two aircraft came. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Approach {
    pub t_ns: i64,
    pub h_m: f64,
    pub v_ft: Option<f64>,
    /// The larger of horizontal over the horizontal minimum and vertical over the vertical one
    /// (horizontal alone when either altitude is unknown); the smallest is the closest approach.
    pub score: f64,
}

/// Horizontal distance, metres, on the local plane.
pub fn dist_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dy = (b.0 - a.0).to_radians() * EARTH_R_M;
    let dx = (b.1 - a.1).to_radians() * EARTH_R_M * ((a.0 + b.0) / 2.0).to_radians().cos();
    dx.hypot(dy)
}

/// What a name or an address given on the command line means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Icao(u32),
    Callsign(String),
}

impl Who {
    /// `0xABCDEF` or `abcdef` (six hex digits) is an address; anything else is a callsign.
    pub fn parse(text: &str) -> Option<Who> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        let hex = t
            .strip_prefix("0x")
            .or_else(|| t.strip_prefix("0X"))
            .unwrap_or(t);
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let digits = hex.bytes().all(|b| b.is_ascii_digit());
            // Six digits and no letter is a callsign unless the 0x was written.
            if digits && hex.len() == t.len() {
                return Some(Who::Callsign(t.to_ascii_uppercase()));
            }
            return u32::from_str_radix(hex, 16).ok().map(Who::Icao);
        }
        Some(Who::Callsign(t.to_ascii_uppercase()))
    }
}

/// The ADS-B reports of each aircraft, in time order. A7.2: cold, one per run.
#[derive(Debug, Clone, Default)]
pub struct Truth {
    by_icao: BTreeMap<u32, Vec<AdsReport>>,
    /// Flight identification of each aircraft that has one.
    names: BTreeMap<u32, String>,
}

/// The first number given to a flight that has no aircraft address; an address is 24 bits.
pub const FLIGHT_BASE: u32 = 0x100_0000;

impl Truth {
    /// The ADS-B reports by address, and each flight named only by identification (its STARS
    /// track points) as an aircraft numbered from [`FLIGHT_BASE`] in name order.
    pub fn new(
        ads: &[AdsReport],
        callsigns: &BTreeMap<u32, String>,
        flights: &BTreeMap<String, Vec<FlightPoint>>,
    ) -> Truth {
        let mut by_icao: BTreeMap<u32, Vec<AdsReport>> = BTreeMap::new();
        for r in ads {
            by_icao.entry(r.icao).or_default().push(*r);
        }
        let mut names: BTreeMap<u32, String> = callsigns
            .iter()
            .filter(|(icao, _)| by_icao.contains_key(icao))
            .map(|(icao, c)| (*icao, c.trim().to_owned()))
            .collect();
        // A flight whose name an ADS-B aircraft carries is that aircraft, not another.
        let taken: Vec<String> = names.values().map(|c| c.to_ascii_uppercase()).collect();
        let unnamed = flights
            .iter()
            .filter(|(name, _)| !taken.contains(&name.trim().to_ascii_uppercase()));
        for (n, (name, points)) in (0u32..).zip(unnamed) {
            let id = FLIGHT_BASE + n;
            names.insert(id, name.trim().to_owned());
            by_icao.insert(
                id,
                points
                    .iter()
                    .map(|p| AdsReport {
                        time_ns: p.time_ns,
                        icao: id,
                        lat_deg: p.lat_deg,
                        lon_deg: p.lon_deg,
                        alt_ft: p.alt_ft,
                        mode_a: oa_track::radar::NONE_CODE,
                    })
                    .collect(),
            );
        }
        for list in by_icao.values_mut() {
            list.sort_by_key(|r| r.time_ns);
            list.dedup_by_key(|r| r.time_ns);
        }
        Truth { by_icao, names }
    }

    pub fn aircraft(&self) -> impl Iterator<Item = u32> + '_ {
        self.by_icao.keys().copied()
    }

    pub fn reports(&self, icao: u32) -> &[AdsReport] {
        self.by_icao.get(&icao).map_or(&[], Vec::as_slice)
    }

    /// The aircraft's position at `t_ns`: between the two reports around it when they are at
    /// most [`MAX_GAP_NS`] apart, else the nearest report when it is within [`NEAREST_NS`].
    pub fn at(&self, icao: u32, t_ns: i64) -> Option<Point> {
        let list = self.by_icao.get(&icao)?;
        let next = list.partition_point(|r| r.time_ns <= t_ns);
        let prev = next.checked_sub(1).and_then(|i| list.get(i));
        let after = list.get(next);
        if let (Some(p), Some(n)) = (prev, after) {
            let span = n.time_ns - p.time_ns;
            if span <= MAX_GAP_NS {
                let f = (t_ns - p.time_ns) as f64 / span as f64;
                return Some(between(p, n, f));
            }
        }
        let nearest = [prev, after]
            .into_iter()
            .flatten()
            .min_by_key(|r| (r.time_ns - t_ns).abs())?;
        ((nearest.time_ns - t_ns).abs() <= NEAREST_NS).then(|| of_report(nearest))
    }

    /// The aircraft covers 25 m/s or more between five seconds before and five seconds after.
    pub fn moving(&self, icao: u32, t_ns: i64) -> bool {
        match (self.at(icao, t_ns - 5 * NS), self.at(icao, t_ns + 5 * NS)) {
            (Some(a), Some(b)) => {
                dist_m((a.lat_deg, a.lon_deg), (b.lat_deg, b.lon_deg)) / 10.0 >= MOVING_MPS
            }
            _ => false,
        }
    }

    /// The aircraft a name or an address means. `Err` says why not.
    pub fn resolve(&self, who: &Who) -> Result<u32, String> {
        match who {
            Who::Icao(a) if self.by_icao.contains_key(a) => Ok(*a),
            Who::Icao(a) => Err(format!("no ADS-B report carries address 0x{a:06X}")),
            Who::Callsign(name) => {
                let found: Vec<u32> = self
                    .names
                    .iter()
                    .filter(|(_, c)| c.eq_ignore_ascii_case(name))
                    .map(|(id, _)| *id)
                    .collect();
                match found.as_slice() {
                    [one] => Ok(*one),
                    [] => Err(format!("no aircraft carries the callsign {name}")),
                    many => Err(format!(
                        "{} aircraft carry the callsign {name}; name one by address",
                        many.len()
                    )),
                }
            }
        }
    }

    /// Aircraft whose callsign holds `text` (any case).
    pub fn find(&self, text: &str) -> Vec<(u32, String)> {
        let needle = text.trim().to_ascii_uppercase();
        self.names
            .iter()
            .filter(|(_, c)| c.to_ascii_uppercase().contains(&needle))
            .map(|(id, c)| (*id, c.clone()))
            .collect()
    }

    /// How an aircraft is written in a report: `0x` and six digits, or `flight` and its name.
    pub fn label(&self, id: u32) -> String {
        if id >= FLIGHT_BASE {
            format!("flight {}", self.names.get(&id).map_or("?", String::as_str))
        } else {
            format!("0x{id:06X}")
        }
    }

    /// The closest approach of `a` and `b` at the times of either one's reports; `moving_only`
    /// leaves out times when either is not moving.
    pub fn closest_approach(
        &self,
        a: u32,
        b: u32,
        minima: (f64, f64),
        moving_only: bool,
    ) -> Option<Approach> {
        let times = self
            .reports(a)
            .iter()
            .chain(self.reports(b))
            .map(|r| r.time_ns);
        let mut best: Option<Approach> = None;
        for t in times {
            let (Some(pa), Some(pb)) = (self.at(a, t), self.at(b, t)) else {
                continue;
            };
            if moving_only && !(self.moving(a, t) && self.moving(b, t)) {
                continue;
            }
            let ap = score_of(&pa, &pb, t, minima);
            if best.is_none_or(|b| ap.score < b.score || (ap.score == b.score && t < b.t_ns)) {
                best = Some(ap);
            }
        }
        best
    }

    /// The pair of aircraft that came closest to each other anywhere in the reports, at whole
    /// seconds, while both were moving. Only pairs with a score under three are looked at.
    pub fn closest_pair(&self, minima: (f64, f64)) -> Option<(u32, u32, Approach)> {
        let first = self
            .by_icao
            .values()
            .filter_map(|l| l.first())
            .map(|r| r.time_ns)
            .min()?;
        let last = self
            .by_icao
            .values()
            .filter_map(|l| l.last())
            .map(|r| r.time_ns)
            .max()?;
        let mut best: Option<(u32, u32, Approach)> = None;
        let cell = |p: &Point| {
            (
                (p.lat_deg / GRID_DEG).floor() as i32,
                (p.lon_deg / GRID_DEG).floor() as i32,
            )
        };
        for sec in first.div_euclid(NS)..=last.div_euclid(NS) {
            let t_ns = sec * NS;
            let mut grid: BTreeMap<(i32, i32), Vec<(u32, Point)>> = BTreeMap::new();
            for icao in self.aircraft() {
                if let Some(p) = self.at(icao, t_ns) {
                    grid.entry(cell(&p)).or_default().push((icao, p));
                }
            }
            for (&(cy, cx), here) in &grid {
                for (dy, dx) in [(0, 0), (0, 1), (1, -1), (1, 0), (1, 1)] {
                    let Some(there) = grid.get(&(cy + dy, cx + dx)) else {
                        continue;
                    };
                    for (i, (a, pa)) in here.iter().enumerate() {
                        let skip = if (dy, dx) == (0, 0) { i + 1 } else { 0 };
                        for (b, pb) in there.iter().skip(skip) {
                            let bound = best.map_or(3.0, |(_, _, c)| c.score);
                            let ap = score_of(pa, pb, t_ns, minima);
                            if ap.score < bound && self.moving(*a, t_ns) && self.moving(*b, t_ns) {
                                best = Some((*a.min(b), *a.max(b), ap));
                            }
                        }
                    }
                }
            }
        }
        best
    }

    /// The aircraft that came closest to `a` while both were moving, and the approach.
    pub fn nearest_partner(&self, a: u32, minima: (f64, f64)) -> Option<(u32, Approach)> {
        let mut best: Option<(u32, Approach)> = None;
        for b in self.aircraft().filter(|b| *b != a) {
            let Some(ap) = self.closest_approach(a, b, minima, true) else {
                continue;
            };
            if best.is_none_or(|(_, c)| ap.score < c.score) {
                best = Some((b, ap));
            }
        }
        best
    }
}

fn score_of(pa: &Point, pb: &Point, t_ns: i64, minima: (f64, f64)) -> Approach {
    let h_m = dist_m((pa.lat_deg, pa.lon_deg), (pb.lat_deg, pb.lon_deg));
    let v_ft = pa.alt_ft.zip(pb.alt_ft).map(|(x, y)| (x - y).abs());
    let score = v_ft.map_or(h_m / minima.0, |v| (h_m / minima.0).max(v / minima.1));
    Approach {
        t_ns,
        h_m,
        v_ft,
        score,
    }
}

fn of_report(r: &AdsReport) -> Point {
    Point {
        lat_deg: r.lat_deg,
        lon_deg: r.lon_deg,
        alt_ft: (r.alt_ft != NONE_ALT).then(|| f64::from(r.alt_ft)),
    }
}

fn between(p: &AdsReport, n: &AdsReport, f: f64) -> Point {
    let alt_ft = match (of_report(p).alt_ft, of_report(n).alt_ft) {
        (Some(x), Some(y)) => Some(x + (y - x) * f),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    };
    Point {
        lat_deg: p.lat_deg + (n.lat_deg - p.lat_deg) * f,
        lon_deg: p.lon_deg + (n.lon_deg - p.lon_deg) * f,
        alt_ft,
    }
}
