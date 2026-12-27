//! Whether each plan the session put on a track was put on the plan's own aircraft (row w5-03: no
//! flight data on a wrong aircraft), judged by two things the join does not read: the flight name
//! the aircraft itself broadcasts, and where ERAM's published position of the flight says it is.
//! The session's record says which plan stood on which track, and how (`joins.tsv`).
//!
//! Also what the feed's messages that name a controlling unit and no plan status are of.

use crate::feeds::{AdsbTimes, Eram, Named};
use crate::grade::{distance_nm, interpolate, Own, POSITION_NM};
use crate::shadow::{callsign, ended, unit_sector, Table};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

/// A position of ERAM's is set against our track only with an update of ours this near in time.
const NEAR_MS: i64 = 6_000;

/// One span of cutoffs a plan stood on a track, one line of `joins.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawn {
    pub kind: String,
    pub gufi: u128,
    pub addr: u32,
    pub first_ms: i64,
    pub last_ms: i64,
}

/// Reads the text of `joins.tsv`.
pub fn parse_joins(text: &str) -> Result<Vec<Drawn>, String> {
    text.lines()
        .enumerate()
        .skip(1)
        .map(|(n, line)| {
            let mut cells = line.split('\t');
            let mut next = || {
                cells
                    .next()
                    .ok_or(format!("joins.tsv line {}: short", n + 1))
            };
            let bad = |_| format!("joins.tsv line {}: not a number", n + 1);
            Ok(Drawn {
                kind: next()?.to_string(),
                gufi: u128::from_str_radix(next()?, 16).map_err(bad)?,
                addr: u32::from_str_radix(next()?, 16).map_err(bad)?,
                first_ms: next()?.parse::<i64>().map_err(bad)? / 1_000_000,
                last_ms: next()?.parse::<i64>().map_err(bad)? / 1_000_000,
            })
        })
        .collect()
}

/// What one judge says of a plan on a track: `None` when it has nothing to judge by.
type Say = Option<bool>;

/// The name as both sides are compared: what is before the padding, upper case.
fn plain(name: &str) -> String {
    name.trim_matches(['\0', ' ']).to_ascii_uppercase()
}

/// The cell of the table for what the two judges said.
fn cell(name: Say, place: Say) -> &'static str {
    match (name, place) {
        (Some(true), Some(true)) => "both right",
        (Some(false), Some(false)) => "both wrong",
        (Some(true), Some(false)) => "name right, position wrong",
        (Some(false), Some(true)) => "name wrong, position right",
        (Some(true), None) => "only the name, right",
        (Some(false), None) => "only the name, wrong",
        (None, Some(true)) => "only the position, right",
        (None, Some(false)) => "only the position, wrong",
        (None, None) => "both missing",
    }
}

/// The two feeds' sides of the judging.
struct Sides<'a> {
    table: &'a Table,
    /// ERAM's positions of each flight: time, latitude, longitude.
    places: HashMap<u128, Vec<(i64, i32, i32)>>,
}

impl Sides<'_> {
    /// The plan's flight name and address as our table last had them by `t_ms`.
    fn plan(&self, gufi: u128, t_ms: i64) -> (String, Option<u32>) {
        let lines = self.table.lines_of(gufi);
        let at = self.table.at(gufi, t_ms).or(lines.first());
        at.map_or((String::new(), None), |l| (plain(&l.callsign), l.addr))
    }

    /// Wrong when the aircraft broadcast names during a span and none was the plan's: the name of
    /// another leg of the hour or the day says nothing of this one.
    fn name(&self, adsb: &AdsbTimes, plan: &str, addr: u32, spans: &[(i64, i64)]) -> Say {
        let names = adsb.names.get(&addr)?;
        if plan.is_empty() {
            return None;
        }
        let said = spans.iter().filter_map(|&span| {
            let mut during = broadcast(names, span, 0);
            if during.is_empty() {
                during = broadcast(names, span, NAME_NEAR_MS);
            }
            (!during.is_empty()).then(|| during.iter().any(|n| callsign(n) == plan))
        });
        said.reduce(|all, right| all && right)
    }

    /// Of ERAM's positions from `part.0` up to `part.1` inside the spans, those within the position
    /// figure's limit of `track` and those beyond it.
    fn place(
        &self,
        track: &[Own],
        gufi: u128,
        spans: &[(i64, i64)],
        part: (i64, i64),
    ) -> (u32, u32) {
        let (mut near, mut far) = (0u32, 0u32);
        let all = self.places.get(&gufi).map_or(&[][..], Vec::as_slice);
        let from = all.partition_point(|p| p.0 < part.0);
        let to = all.partition_point(|p| p.0 < part.1);
        for &(t, lat, lon) in all.get(from..to).unwrap_or_default() {
            if !spans
                .iter()
                .any(|s| (s.0 - NEAR_MS..=s.1 + NEAR_MS).contains(&t))
            {
                continue;
            }
            let t_ns = t.saturating_mul(1_000_000);
            let at = track.partition_point(|o| o.time_ns <= t_ns);
            let before = at.checked_sub(1).and_then(|i| track.get(i));
            let after = track.get(at);
            let close = |o: &&Own| (o.time_ns - t_ns).abs() <= NEAR_MS * 1_000_000;
            let own = match (before.filter(close), after.filter(close)) {
                (Some(a), Some(b)) => interpolate(a, b, t_ns),
                (Some(a), None) => *a,
                (None, Some(b)) => *b,
                (None, None) => continue,
            };
            if distance_nm((lat, lon), (own.lat_e7, own.lon_e7)) <= POSITION_NM {
                near += 1;
            } else {
                far += 1;
            }
        }
        (near, far)
    }
}

/// With no name broadcast during a span, one this near before or after it says what flew.
const NAME_NEAR_MS: i64 = 60_000;

/// The names broadcast from `near_ms` before the span to `near_ms` after it.
fn broadcast(names: &[Named], (first, last): (i64, i64), near_ms: i64) -> Vec<&[u8; 8]> {
    let near = |n: &&Named| n.first_ms <= last + near_ms && n.last_ms >= first - near_ms;
    names.iter().filter(near).map(|n| &n.name).collect()
}

/// The spans of each plan on each track.
type Pairs = BTreeMap<(u128, u32), Vec<(i64, i64)>>;

/// The groups a plan on a track is counted in.
const GROUPS: [&str; 8] = [
    "code alone",
    "code and position check",
    "product, by the address",
    "product, by a confirmed code, plan with no address",
    "product, by a confirmed code, plan with another address",
    "drawn on the scope",
    "given as joined by the interface",
    "given by the interface as an unconfirmed code join",
];

/// The pairs of each group, with their spans.
fn grouped(drawn: &[Drawn], sides: &Sides<'_>) -> [Pairs; 8] {
    let mut out: [Pairs; 8] = Default::default();
    for d in drawn {
        let groups: &[usize] = match d.kind.as_str() {
            "pick" => &[0],
            "refused" => &[1],
            "address" => &[2],
            "drawn" => &[5],
            "published" => &[6],
            "unconfirmed" => &[7],
            "joined" => match sides.plan(d.gufi, d.last_ms).1 {
                None => &[1, 3],
                Some(a) if a != d.addr => &[1, 4],
                Some(_) => &[1],
            },
            _ => &[],
        };
        for &g in groups {
            if let Some(of) = out.get_mut(g) {
                of.entry((d.gufi, d.addr))
                    .or_default()
                    .push((d.first_ms, d.last_ms));
            }
        }
    }
    out
}

/// What the cause of a wrong verdict is found by: the plan's name and state, the names the
/// aircraft broadcast, and how many of its reports inside the spans were on the ground, of how
/// many.
fn evidence(
    sides: &Sides<'_>,
    adsb: &AdsbTimes,
    (gufi, addr): (u128, u32),
    spans: &[(i64, i64)],
) -> String {
    let last = spans.iter().map(|s| s.1).max().unwrap_or(0);
    let state = sides.table.at(gufi, last).map_or(0, |l| l.plan_state);
    let names = adsb.names.get(&addr).map_or(String::new(), |names| {
        let during = spans
            .iter()
            .flat_map(|&s| broadcast(names, s, NAME_NEAR_MS));
        let during: BTreeSet<String> = during.map(callsign).collect();
        during.into_iter().collect::<Vec<_>>().join(",")
    });
    let inside = |times: Option<&Vec<i64>>| {
        times
            .into_iter()
            .flatten()
            .filter(|t| spans.iter().any(|s| (s.0..=s.1).contains(t)))
            .count()
    };
    format!(
        "{}\t{state}\t{names}\t{}\t{}",
        sides.plan(gufi, last).0,
        inside(adsb.ground.get(&addr)),
        inside(adsb.all.get(&addr))
    )
}

/// The pairs of every group and, for each, how near our track ERAM's positions were.
pub struct Judges<'a> {
    sides: Sides<'a>,
    pairs: [Pairs; 8],
    /// By the group's number, the flight and the address.
    places: HashMap<(usize, u128, u32), (u32, u32)>,
}

impl<'a> Judges<'a> {
    pub fn new(drawn: &[Drawn], table: &'a Table, rows: &[Eram]) -> Self {
        let mut places: HashMap<u128, Vec<(i64, i32, i32)>> = HashMap::new();
        for r in rows {
            if let Some((t, lat, lon, _)) = r.position {
                places.entry(r.gufi).or_default().push((t, lat, lon));
            }
        }
        for of in places.values_mut() {
            of.sort_unstable();
            of.dedup();
        }
        let sides = Sides { table, places };
        Self {
            pairs: grouped(drawn, &sides),
            sides,
            places: HashMap::new(),
        }
    }

    /// Sets ERAM's positions from `part.0` up to `part.1` against our tracks in `frames`, which
    /// must reach [`NEAR_MS`] beyond the part.
    pub fn add(&mut self, frames: &[(i64, Vec<(u32, Own)>)], part: (i64, i64)) {
        let wanted: BTreeSet<u32> = self.pairs.iter().flatten().map(|(p, _)| p.1).collect();
        let mut tracks: HashMap<u32, Vec<Own>> = HashMap::new();
        for (_, frame) in frames {
            for (addr, own) in frame.iter().filter(|(a, _)| wanted.contains(a)) {
                tracks.entry(*addr).or_default().push(*own);
            }
        }
        for (group, pairs) in self.pairs.iter().enumerate() {
            for (&(gufi, addr), spans) in pairs {
                let Some(track) = tracks.get(&addr) else {
                    continue;
                };
                let (near, far) = self.sides.place(track, gufi, spans, part);
                let total = self.places.entry((group, gufi, addr)).or_default();
                *total = (total.0 + near, total.1 + far);
            }
        }
    }

    /// The counts, `judged` lines of group, cell and number, and a line for each pair a judge
    /// called wrong.
    pub fn finish(&self, adsb: &AdsbTimes) -> (String, String) {
        let (mut counts, mut wrong) = (String::new(), String::new());
        for (at, (group, pairs)) in GROUPS.iter().zip(&self.pairs).enumerate() {
            let mut cells: BTreeMap<String, u64> = BTreeMap::new();
            for ((gufi, addr), spans) in pairs {
                let last = spans.iter().map(|s| s.1).max().unwrap_or(0);
                let (plan_name, plan_addr) = self.sides.plan(*gufi, last);
                let name = self.sides.name(adsb, &plan_name, *addr, spans);
                let (near, far) = self
                    .places
                    .get(&(at, *gufi, *addr))
                    .copied()
                    .unwrap_or_default();
                // Right when at least half of the positions are near our track.
                let place = (near + far > 0).then_some(near >= far);
                let said = cell(name, place);
                *cells.entry(said.to_string()).or_default() += 1;
                if let Some(other) = plan_addr.filter(|a| a != addr) {
                    let seen = if adsb.all.contains_key(&other) {
                        "an aircraft at the plan's address in the hour"
                    } else {
                        "no aircraft at the plan's address in the hour"
                    };
                    if *group == GROUPS[4] {
                        *cells.entry(format!("{seen}: {said}")).or_default() += 1;
                    }
                }
                if name == Some(false) || place == Some(false) {
                    let why = evidence(&self.sides, adsb, (*gufi, *addr), spans);
                    let _ = writeln!(wrong, "{group}\t{gufi:032x}\t{addr:06X}\t{said}\t{why}");
                }
            }
            for (said, n) in cells {
                let _ = writeln!(counts, "judged\t{group}\t{said}\t{n}");
            }
        }
        (counts, wrong)
    }
}

/// Of the messages of `centre`'s copy that name a controlling unit of that centre with a sector:
/// how many state each plan status, and of the flights with one that states none, how many our
/// table held by then, never, or only later, and how many had ended before it.
pub fn no_status(rows: &[Eram], table: &Table, centre: [u8; 4]) -> String {
    let mut statuses: BTreeMap<u8, u64> = BTreeMap::new();
    let mut over: BTreeSet<u128> = BTreeSet::new();
    let mut flights: BTreeMap<u128, [bool; 4]> = BTreeMap::new();
    for m in rows.iter().filter(|m| m.centre == centre) {
        // The centre's code and a unit's identifier are both zero padded to four bytes.
        let named = m
            .controlling
            .is_some_and(|c| c.starts_with(&centre) && !unit_sector(&c).ends_with('/'));
        if named {
            *statuses.entry(m.status).or_default() += 1;
            if m.status == 0 {
                let of = flights.entry(m.gufi).or_default();
                let held = table.at(m.gufi, m.recv_ms).is_some();
                let ever = !table.lines_of(m.gufi).is_empty();
                for (seen, now) in
                    of.iter_mut()
                        .zip([held, !held && !ever, !held && ever, over.contains(&m.gufi)])
                {
                    *seen |= now;
                }
            }
        }
        if ended(m.status) {
            over.insert(m.gufi);
        }
    }
    let mut out = String::new();
    for (status, n) in statuses {
        let _ = writeln!(out, "status\tmessages that state status {status}\t{n}");
    }
    let names = [
        "held by then",
        "never held",
        "held only later",
        "ended before it",
    ];
    for (at, name) in names.iter().enumerate() {
        let n = flights
            .values()
            .filter(|f| f.get(at) == Some(&true))
            .count();
        let _ = writeln!(
            out,
            "status\tflights with a message of no status, {name}\t{n}"
        );
    }
    out
}

#[cfg(test)]
#[path = "judges_tests.rs"]
mod tests;
