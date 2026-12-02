//! The airport terminal areas and the corridors of the product's MSAW, read from the CIFP. Shell
//! (B3): a pure function of a parsed file and the configuration's values, so that the same file
//! and settings always give the same areas and corridors.
//!
//! An airport terminal area (OA-MSAW-059) is a circle of `airport_area_nm` around the reference
//! point of every airport the file marks as having an instrument approach, below its elevation
//! plus `airport_area_ceiling_ft_agl`, with the clearance `airport_area_clearance_ft`.
//!
//! The corridors (OA-MSAW-060) are made for the airports the configuration names (`cifp_airport`
//! lines: approach, runway strip and departure corridors) and, with `cifp_area_margin_nm`, for every
//! airport with an instrument approach whose reference point is in the area given (approach and
//! runway strip only). For each runway end with an approach that publishes an altitude at its final
//! approach fix, one capture box: the strip under the extended centreline from the landing threshold
//! outward to the fix (5 NM when the fix cannot be placed or is farther), of constant half-width
//! `approach_half_width_nm`, with the procedure's own path as its surface: the threshold crossing
//! height over the threshold elevation at the lowest vertical angle the runway end's final approach
//! legs publish (3 degrees and 50 ft where the file gives none, counted). The fix is the leg whose
//! fourth waypoint description code is `F`; its altitude is read as a floor (at, at or above, the
//! lower bound of a between; an at-or-below altitude is a ceiling and is none). Where a runway end
//! has several approaches, the one with the lowest fix altitude gives the corridor, so that the
//! surface never forbids what any published approach allows. A runway end with no such approach has
//! no corridor and the general floor applies there: the net alerts, it does not assume.
//!
//! A strip of the runway's half-width plus 0.3 NM under a flat surface at the threshold elevation
//! continues the approach corridor along the runway (it begins 1 NM outside the threshold, so that
//! a circle over the threshold is inside one of them). At each runway end of a named airport that
//! has a SID (a runway transition of one) or is the reverse of an approach end, a departure corridor
//! runs 5 NM from the departure end along the runway heading, 0.3 NM either side widening to 2 NM.
//!
//! The file is read as a stream ([`Held::read`]): each record is reduced to what the build needs as it
//! is decoded (an approach to its runway, final approach fix and angle; a fix to its position) and
//! dropped, so the memory held is that of the reductions, not of the file.
//!
//! Nothing is repaired and nothing is dropped silently: every record or runway end left out is
//! counted under its reason in [`CifpCounts`].

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

use oa_arinc424::{
    altitude_feet, runway_designator, AltitudeDescription, FixRef, Item, Leg, Position, Procedure,
    ProcedureKind, Runway, WaypointKind,
};
use oa_msaw::{Corridor, CK_APPROACH, CK_DEPARTURE, CK_RUNWAY};

use crate::msaw_provider::floors::AirportArea;

/// Metres per degree of latitude (mean radius), the core's.
const M_PER_DEG: f64 = 111_194.926_644_558_74;
const NM_M: f64 = 1852.0;
const FT_M: f64 = 0.3048;
/// Half-width of a departure corridor at its start and at its far end, nautical miles (A2.08: the
/// departure area reaches 2 NM). Development values.
const DEPARTURE_NEAR_HALF_WIDTH_NM: f64 = 0.3;
const DEPARTURE_FAR_HALF_WIDTH_NM: f64 = 2.0;
/// The length of an approach corridor when the fix cannot be placed or is farther than this
/// (A2.08: 5 NM with no final approach fix or one further out), nautical miles.
const DEFAULT_FAF_NM: f64 = 5.0;
/// A fix closer to the threshold than this is not taken for the final approach fix of a
/// straight-in approach, nautical miles.
const FAF_MIN_NM: f64 = 1.0;
/// Length of a departure corridor, nautical miles.
const DEPARTURE_NM: f64 = 5.0;
/// Half-width of the strip along a runway beyond the runway's own, nautical miles.
const RUNWAY_MARGIN_NM: f64 = 0.3;
/// How far outside the threshold the strip along the runway begins, metres.
const RUNWAY_OVERLAP_M: f64 = NM_M;
/// The range of a final approach's published vertical path angle taken as one, degrees: a value
/// outside it is a step-down or a data fault, not the glidepath. The file codes 0.00 where an
/// approach has no angle (a VOR, NDB or localizer approach with no vertical path).
const MIN_PATH_ANGLE_DEG: f64 = 2.0;
const MAX_PATH_ANGLE_DEG: f64 = 6.0;
/// The vertical path angle and threshold crossing height taken where the CIFP gives none.
const DEFAULT_PATH_ANGLE_DEG: f64 = 3.0;
const DEFAULT_TCH_FT: i32 = 50;
/// The runway width taken where the CIFP gives none, feet.
const DEFAULT_RUNWAY_WIDTH_FT: f64 = 200.0;
/// The most airport terminal areas a session holds.
pub const MAX_AIRPORT_AREAS: usize = 16_384;

/// What the CIFP gave and what it could not: every count is of records or runway ends, and every
/// one left out is under its reason. Published with the session's provenance and on every frame.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CifpCounts {
    /// Airports the file marks as having an instrument approach.
    pub airports_with_approach: u64,
    /// Airport terminal areas made.
    pub airport_areas: u64,
    /// Airports whose corridors were asked for (named, or in the area).
    pub airports_in_scope: u64,
    pub approach_corridors: u64,
    pub runway_corridors: u64,
    pub departure_corridors: u64,
    /// Records the parser refused (their airports, runways and legs are missing from the above).
    pub refused_records: u64,
    /// An airport with an approach and no elevation: its terminal area cannot be placed.
    pub refused_airport_no_elevation: u64,
    /// Terminal areas beyond [`MAX_AIRPORT_AREAS`].
    pub refused_airport_capacity: u64,
    /// A runway end with an approach, none of whose approaches publishes an altitude at a final
    /// approach fix: no approach corridor.
    pub refused_runway_no_fix_altitude: u64,
    /// A runway end with no direction (no opposite threshold and no magnetic bearing).
    pub refused_runway_no_direction: u64,
    /// A runway end with no elevation (neither its threshold's nor the airport's).
    pub refused_runway_no_elevation: u64,
    /// An approach of an airport in scope that names no runway (`VOR-A`): no corridor can stand
    /// for it.
    pub refused_approach_no_runway: u64,
    /// A corridor the core refuses (a value out of its range).
    pub refused_corridor_invalid: u64,
    /// Corridors beyond the room the configuration's own leave.
    pub refused_corridor_capacity: u64,
    /// Approach corridors whose final approach fix the file does not place: 5 NM is taken. The
    /// five counts below, one for the reason each, add up to it.
    pub default_fix_unplaced: u64,
    /// The final approach leg names no fix.
    pub unplaced_fix_not_named: u64,
    /// The fix is a terminal waypoint (`PC`) the file does not hold.
    pub unplaced_terminal_waypoint: u64,
    /// The fix is an enroute waypoint (`EA`) the file does not hold.
    pub unplaced_enroute_waypoint: u64,
    /// The fix is a VOR or DME (`D`), an NDB (`DB`) or a terminal NDB (`PN`) the file does not
    /// hold.
    pub unplaced_navaid: u64,
    /// The fix is in a section the loader does not place (a localizer, an airport point).
    pub unplaced_other_section: u64,
    /// Approach corridors whose final approach fix is placed nearer than 1 NM to the threshold:
    /// 5 NM is taken.
    pub default_fix_too_near: u64,
    /// Approach corridors whose final approach fix is placed farther than 5 NM from the threshold:
    /// 5 NM is taken, as the capture rule sets (A2.08: 5 NM with a fix further out). The file
    /// places the fix; this is the rule's length, not a fix left open.
    pub default_fix_beyond_5_nm: u64,
    /// Approach corridors with no published final approach angle (3 degrees taken) and none
    /// with a threshold crossing height (50 ft taken).
    pub default_path_angle: u64,
    pub default_crossing_height: u64,
}

/// What [`build`] is asked for. A7.2: cold struct, size guard waived.
pub struct CifpParams<'a> {
    pub airport_area_nm: f64,
    pub airport_area_ceiling_ft_agl: i32,
    pub airport_area_clearance_ft: i32,
    pub approach_half_width_nm: f64,
    /// The airports whose corridors, departure corridors included, are asked for by name.
    pub named: &'a [String],
    /// With the area (south, north, west, east, degrees), every airport with an approach whose
    /// reference point is in it, but the named ones, gets approach corridors and strips.
    pub area: Option<(f64, f64, f64, f64)>,
    /// How many corridors may be made; the rest are counted.
    pub room: usize,
    /// How many airport terminal areas may be made; the rest are counted.
    pub max_airports: usize,
    /// True if the core takes the corridor.
    pub accepts: &'a dyn Fn(&Corridor) -> bool,
}

/// What [`build`] made.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CifpBuild {
    /// The terminal areas, sorted by latitude (the lookup bisects on it).
    pub airports: Vec<AirportArea>,
    pub corridors: Vec<Corridor>,
    pub counts: CifpCounts,
}

/// The runway an approach ident names, as the designator of its runway record: the type letter,
/// two digits and an optional L, R or C (`I04R` gives `04R`, `R22L-Z` gives `22L`); `None` for an
/// approach that names no runway (`VOR-A`).
pub fn approach_runway(ident: &str) -> Option<String> {
    let rest = ident.get(1..)?;
    let mut chars = rest.chars();
    let (a, b) = (chars.next()?, chars.next()?);
    if !(a.is_ascii_digit() && b.is_ascii_digit()) {
        return None;
    }
    let mut out = format!("{a}{b}");
    if let Some(c) = chars.next().filter(|c| matches!(c, 'L' | 'R' | 'C')) {
        out.push(c);
    }
    Some(out)
}

/// The designator of the other end of the runway (`04L` gives `22R`), `None` if it has no number.
fn opposite_designator(d: &str) -> Option<String> {
    let n: u32 = d.get(..2)?.parse().ok()?;
    if !(1..=36).contains(&n) {
        return None;
    }
    let other = (n + 17) % 36 + 1;
    let side = match d.get(2..)? {
        "L" => "R",
        "R" => "L",
        "C" => "C",
        "" => "",
        _ => return None,
    };
    Some(format!("{other:02}{side}"))
}

/// The initial true bearing from one point to another, degrees in `0..360`.
fn bearing_deg(a: &Position, b: &Position) -> f64 {
    let (la1, la2) = (a.lat.to_radians(), b.lat.to_radians());
    let dlon = (b.lon - a.lon).to_radians();
    let y = oa_math::sin(dlon) * oa_math::cos(la2);
    let x = oa_math::cos(la1) * oa_math::sin(la2)
        - oa_math::sin(la1) * oa_math::cos(la2) * oa_math::cos(dlon);
    oa_math::rem_euclid(oa_math::atan2(y, x).to_degrees(), 360.0)
}

/// The opposite direction of a course in `0..360`, degrees.
fn reverse_deg(course: f64) -> f64 {
    if course >= 180.0 {
        course - 180.0
    } else {
        course + 180.0
    }
}

/// The great-circle distance between two points, metres (mean radius, as the core's scale).
fn distance_m(a: &Position, b: &Position) -> f64 {
    let (la1, la2) = (a.lat.to_radians(), b.lat.to_radians());
    let (dla, dlo) = (la2 - la1, (b.lon - a.lon).to_radians());
    let s_la = oa_math::sin(dla / 2.0);
    let s_lo = oa_math::sin(dlo / 2.0);
    let h = s_la * s_la + oa_math::cos(la1) * oa_math::cos(la2) * s_lo * s_lo;
    2.0 * oa_math::asin(oa_ieee::sqrt(h).min(1.0)) * M_PER_DEG * 180.0 / core::f64::consts::PI
}

/// The point `dist_m` from (`lat`, `lon`) along `course` degrees, on the core's flat scale.
fn moved(lat: f64, lon: f64, course: f64, dist_m: f64) -> (f64, f64) {
    let (s, co) = oa_math::sin_cos(course.to_radians());
    let la = lat + dist_m * co / M_PER_DEG;
    (
        la,
        lon + dist_m * s / (M_PER_DEG * oa_math::cos(lat.to_radians())),
    )
}

/// The altitude of a leg as a floor, feet: at, at or above, the lower bound of a between, the
/// first altitude of a glide slope intercept (`G`, `H`, `I`, `J`: the second is the slope's own);
/// none for an at-or-below altitude (a ceiling).
fn leg_floor_ft(leg: &Leg) -> Option<i32> {
    let alt = match leg.altitude_description {
        None
        | Some(
            AltitudeDescription::At
            | AltitudeDescription::AtOrAbove
            | AltitudeDescription::Other('G' | 'H' | 'I' | 'J'),
        ) => leg.altitude1,
        Some(AltitudeDescription::Between) => leg.altitude2.or(leg.altitude1),
        Some(_) => None,
    };
    alt.and_then(altitude_feet)
}

/// One approach, reduced to what a corridor needs: the runway it names, the altitude at its final
/// approach fix and the fix, the lowest published angle of its final approach legs.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, PartialEq)]
struct Approach {
    /// `None` for an approach that names no runway (`VOR-A`).
    runway: Option<String>,
    faf: Option<Faf>,
    angle_deg: Option<f64>,
}

/// The first leg of an approach coded as its final approach fix that gives an altitude as a floor.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, PartialEq)]
struct Faf {
    floor_ft: i32,
    fix: Option<FixRef>,
}

/// What a fix key names: the table a fix is looked up in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FixKind {
    TerminalWaypoint,
    EnrouteWaypoint,
    TerminalNdb,
    Ndb,
    Vor,
}

/// Why a fix is not placed: the table it is looked up in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unplaced {
    TerminalWaypoint,
    EnrouteWaypoint,
    Navaid,
    Other,
}

/// Where a final approach fix is, as far as the file says.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FafAt {
    /// Metres from the runway threshold.
    Placed(f64),
    /// The leg names no fix.
    NotNamed,
    Missing(Unplaced),
}

/// A fix as it is looked up: its table and the two parts of its name (airport and identifier for
/// the terminal ones, identifier and region for the others), padded to five bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FixKey {
    kind: FixKind,
    first: [u8; 5],
    second: [u8; 5],
}

impl FixKey {
    fn new(kind: FixKind, first: &str, second: &str) -> Self {
        let pad = |s: &str| {
            let mut out = [b' '; 5];
            for (o, b) in out.iter_mut().zip(s.bytes()) {
                *o = b;
            }
            out
        };
        FixKey {
            kind,
            first: pad(first),
            second: pad(second),
        }
    }
}

/// What the build keeps of the file, reduced as the file is read: the airports, their runways, each
/// approach as a few values, the runways the SIDs name, and the positions of the fixes. The file's
/// records are never held, so the whole country takes a few megabytes, not the file's bulk.
// A7.2: cold struct, size guard waived
#[derive(Debug, Default)]
pub struct Held {
    airports: Vec<oa_arinc424::Airport>,
    /// The first record of each airport ident, an index into `airports`.
    first_airport: BTreeMap<String, usize>,
    runways: BTreeMap<String, Vec<Runway>>,
    approaches: BTreeMap<String, Vec<Approach>>,
    /// The runway numbers the SIDs of an airport name by a runway transition (`27L`, `27R`).
    sid_runways: BTreeMap<String, BTreeSet<String>>,
    /// Every fix with a position, sorted by key (the first of equal keys is the one the file lists
    /// first).
    fixes: Vec<(FixKey, Position)>,
    refused_records: u64,
}

impl Held {
    /// Reads a CIFP from a reader without holding it: see [`oa_arinc424::parse_reader_with`] for
    /// what is decoded and refused.
    pub fn read<R: BufRead>(reader: R, source: &str) -> Result<Held, oa_arinc424::Error> {
        let mut held = Held::default();
        let cifp = oa_arinc424::parse_reader_with(reader, source, &mut |i| held.absorb(i))?;
        held.refused_records = (cifp.errors.len() + cifp.errors_dropped) as u64;
        // Stable, so equal keys stay in the file's order and the first is the one found.
        held.fixes.sort_by_key(|(k, _)| *k);
        held.fixes.dedup_by_key(|(k, _)| *k);
        held.fixes.shrink_to_fit();
        Ok(held)
    }

    /// True if the file held at least one airport.
    pub fn has_airport(&self) -> bool {
        !self.airports.is_empty()
    }

    /// The idents of the airports the file marks as having an instrument approach, in file order
    /// (the real-file run names them).
    #[cfg(test)]
    pub(crate) fn ifr_idents(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.airports
            .iter()
            .filter(|a| a.ifr_capable && seen.insert(a.ident.as_str()))
            .map(|a| a.ident.clone())
            .collect()
    }

    fn absorb(&mut self, item: Item) {
        match item {
            Item::Airport(a) => {
                self.first_airport
                    .entry(a.ident.clone())
                    .or_insert(self.airports.len());
                self.airports.push(a);
            }
            Item::Runway(r) => self
                .runways
                .entry(r.airport_ident.clone())
                .or_default()
                .push(r),
            Item::VhfNavaid(v) => {
                // A DME-only facility has no VOR position: its DME's is the fix.
                if let Some(p) = v.vor_position.or(v.dme_position) {
                    self.fixes
                        .push((FixKey::new(FixKind::Vor, &v.ident, &v.icao_region), p));
                }
            }
            Item::Ndb(n) => self.fixes.push((
                FixKey::new(FixKind::Ndb, &n.ident, &n.icao_region),
                n.position,
            )),
            Item::TerminalNdb(n) => {
                if let Some(a) = n.airport_ident.as_deref() {
                    self.fixes
                        .push((FixKey::new(FixKind::TerminalNdb, a, &n.ident), n.position));
                }
            }
            Item::Waypoint(w) => {
                let key = match w.kind {
                    WaypointKind::Enroute => {
                        FixKey::new(FixKind::EnrouteWaypoint, &w.ident, &w.icao_region)
                    }
                    WaypointKind::Terminal => {
                        FixKey::new(FixKind::TerminalWaypoint, &w.area, &w.ident)
                    }
                };
                self.fixes.push((key, w.position));
            }
            Item::Procedure(p) => match p.kind {
                ProcedureKind::Approach => self
                    .approaches
                    .entry(p.airport_ident.clone())
                    .or_default()
                    .push(summarize(&p)),
                ProcedureKind::Sid => {
                    let named = sid_runways_of(&p);
                    if !named.is_empty() {
                        self.sid_runways
                            .entry(p.airport_ident.clone())
                            .or_default()
                            .extend(named);
                    }
                }
                ProcedureKind::Star => {}
            },
        }
    }

    /// The position of the fix a leg names, from the terminal waypoints of the airport, the
    /// enroute waypoints, the NDBs, the VORs and DMEs and the airport's runway thresholds; the
    /// reason if the CIFP does not place it.
    fn fix_position(&self, airport: &str, fix: &FixRef) -> Result<Position, Unplaced> {
        let (id, region) = (fix.ident.as_str(), fix.icao_region.as_str());
        let (key, why) = match (fix.section, fix.subsection) {
            ('P', 'C') => (
                FixKey::new(FixKind::TerminalWaypoint, airport, id),
                Unplaced::TerminalWaypoint,
            ),
            ('E', 'A') => (
                FixKey::new(FixKind::EnrouteWaypoint, id, region),
                Unplaced::EnrouteWaypoint,
            ),
            ('P', 'N') => (
                FixKey::new(FixKind::TerminalNdb, airport, id),
                Unplaced::Navaid,
            ),
            ('D', 'B') => (FixKey::new(FixKind::Ndb, id, region), Unplaced::Navaid),
            ('D', _) => (FixKey::new(FixKind::Vor, id, region), Unplaced::Navaid),
            // A runway threshold named as a fix (`RW36`, `RW09L`).
            ('P', 'G') => {
                return id
                    .strip_prefix("RW")
                    .and_then(|d| {
                        self.runways_at(airport)
                            .iter()
                            .find(|r| runway_designator(r) == d.trim())
                    })
                    .map(|r| r.threshold)
                    .ok_or(Unplaced::Other);
            }
            _ => return Err(Unplaced::Other),
        };
        let at = self
            .fixes
            .binary_search_by_key(&key, |(k, _)| *k)
            .map_err(|_| why)?;
        self.fixes.get(at).map(|(_, p)| *p).ok_or(why)
    }

    fn runways_at(&self, airport: &str) -> &[Runway] {
        self.runways.get(airport).map_or(&[], Vec::as_slice)
    }

    fn approaches_at(&self, airport: &str) -> &[Approach] {
        self.approaches.get(airport).map_or(&[], Vec::as_slice)
    }
}

/// An approach as the build needs it. Its final approach segment is from the final approach fix
/// leg on (the legs before it carry step-down angles); the angle is the lowest descent angle of a
/// usable size there.
fn summarize(p: &Procedure) -> Approach {
    let mut angle_deg: Option<f64> = None;
    for rt in &p.routes {
        let Some(from) = rt.legs.iter().position(|l| l.description[3] == 'F') else {
            continue;
        };
        for a in rt
            .legs
            .iter()
            .skip(from)
            .filter_map(|l| l.vertical_angle_deg)
            .filter(|a| (MIN_PATH_ANGLE_DEG..=MAX_PATH_ANGLE_DEG).contains(&-*a))
        {
            angle_deg = Some(angle_deg.map_or(-a, |b| b.min(-a)));
        }
    }
    let faf = p
        .routes
        .iter()
        .flat_map(|rt| rt.legs.iter())
        .filter(|l| l.description[3] == 'F')
        .find_map(|l| {
            leg_floor_ft(l).map(|floor_ft| Faf {
                floor_ft,
                fix: l.fix.clone(),
            })
        });
    Approach {
        runway: approach_runway(&p.ident),
        faf,
        angle_deg,
    }
}

/// The runway numbers a SID names by a runway transition (`RW27L` gives `27L`; `RW27B`, both
/// parallel runways, gives `27L`, `27R` and `27C`).
fn sid_runways_of(p: &Procedure) -> BTreeSet<String> {
    let mut v = BTreeSet::new();
    for rt in &p.routes {
        let Some(rw) = rt.transition.strip_prefix("RW") else {
            continue;
        };
        let rw = rw.trim();
        if let Some(n) = rw.strip_suffix('B') {
            for side in ["L", "R", "C"] {
                v.insert(format!("{n}{side}"));
            }
            v.insert(n.to_string());
        } else {
            v.insert(rw.to_string());
        }
    }
    v
}

/// The direction a runway end lands toward, degrees true: toward the other end's threshold where
/// the file has it, else the magnetic bearing and the airport's variation.
fn landing_course(
    ix: &Held,
    airport: &oa_arinc424::Airport,
    r: &Runway,
    designator: &str,
) -> Option<f64> {
    opposite_designator(designator)
        .and_then(|o| {
            ix.runways_at(&airport.ident)
                .iter()
                .find(|x| runway_designator(x) == o)
                .map(|o| bearing_deg(&r.threshold, &o.threshold))
        })
        .or_else(|| {
            r.magnetic_bearing
                .map(|m| oa_math::rem_euclid(m + airport.magnetic_variation.unwrap_or(0.0), 360.0))
        })
}

/// What the approaches of one runway end say: the lowest altitude at a final approach fix, how far
/// the fix is from the threshold if the file places it, and the lowest published final angle.
struct Finals {
    any: bool,
    fix_altitude_ft: Option<(i32, FafAt)>,
    angle_deg: Option<f64>,
}

fn finals(ix: &Held, airport: &str, r: &Runway, designator: &str) -> Finals {
    let mut out = Finals {
        any: false,
        fix_altitude_ft: None,
        angle_deg: None,
    };
    for p in ix.approaches_at(airport) {
        if p.runway.as_deref() != Some(designator) {
            continue;
        }
        out.any = true;
        if let Some(a) = p.angle_deg {
            out.angle_deg = Some(out.angle_deg.map_or(a, |b| b.min(a)));
        }
        if let Some(faf) = &p.faf {
            let dist = match faf.fix.as_ref() {
                None => FafAt::NotNamed,
                Some(f) => match ix.fix_position(airport, f) {
                    Ok(pos) => FafAt::Placed(distance_m(&r.threshold, &pos)),
                    Err(why) => FafAt::Missing(why),
                },
            };
            // The lowest altitude wins; its distance goes with it.
            if out
                .fix_altitude_ft
                .is_none_or(|(low, _)| faf.floor_ft < low)
            {
                out.fix_altitude_ft = Some((faf.floor_ft, dist));
            }
        }
    }
    out
}

/// The whole of what one airport's corridors need, with the values the counts are taken from.
// A7.2: cold struct, size guard waived
struct Maker<'a> {
    half_width_nm: f64,
    accepts: &'a dyn Fn(&Corridor) -> bool,
    room: usize,
    corridors: Vec<Corridor>,
    counts: CifpCounts,
}

impl Maker<'_> {
    /// Takes a corridor if the core accepts it and there is room; else counts it.
    fn push(&mut self, c: Corridor, kind_count: fn(&mut CifpCounts) -> &mut u64) {
        if !(self.accepts)(&c) {
            self.counts.refused_corridor_invalid += 1;
        } else if self.corridors.len() >= self.room {
            self.counts.refused_corridor_capacity += 1;
        } else {
            *kind_count(&mut self.counts) += 1;
            self.corridors.push(c);
        }
    }

    /// The corridors of one airport; `full` adds the departure corridors.
    fn airport(&mut self, ix: &Held, apt: &oa_arinc424::Airport, full: bool) {
        let airport = apt.ident.as_str();
        self.counts.airports_in_scope += 1;
        let mut with_approach: BTreeSet<String> = BTreeSet::new();
        for r in ix.runways_at(airport) {
            let designator = runway_designator(r);
            let f = finals(ix, airport, r, designator);
            if !f.any {
                continue;
            }
            let Some((faf_alt_ft, dist)) = f.fix_altitude_ft else {
                self.counts.refused_runway_no_fix_altitude += 1;
                continue;
            };
            let Some(course) = landing_course(ix, apt, r, designator) else {
                self.counts.refused_runway_no_direction += 1;
                continue;
            };
            let Some(thr_elev_ft) = r.threshold_elevation_ft.or(apt.elevation_ft) else {
                self.counts.refused_runway_no_elevation += 1;
                continue;
            };
            let faf_nm = match dist {
                FafAt::Placed(d) if (FAF_MIN_NM..=DEFAULT_FAF_NM).contains(&(d / NM_M)) => d / NM_M,
                FafAt::Placed(d) => {
                    match (d / NM_M).partial_cmp(&FAF_MIN_NM) {
                        Some(core::cmp::Ordering::Less) => self.counts.default_fix_too_near += 1,
                        _ => self.counts.default_fix_beyond_5_nm += 1,
                    }
                    DEFAULT_FAF_NM
                }
                unplaced => {
                    self.counts.default_fix_unplaced += 1;
                    let why = match unplaced {
                        FafAt::Missing(Unplaced::TerminalWaypoint) => {
                            &mut self.counts.unplaced_terminal_waypoint
                        }
                        FafAt::Missing(Unplaced::EnrouteWaypoint) => {
                            &mut self.counts.unplaced_enroute_waypoint
                        }
                        FafAt::Missing(Unplaced::Navaid) => &mut self.counts.unplaced_navaid,
                        FafAt::Missing(Unplaced::Other) => &mut self.counts.unplaced_other_section,
                        _ => &mut self.counts.unplaced_fix_not_named,
                    };
                    *why += 1;
                    DEFAULT_FAF_NM
                }
            };
            if f.angle_deg.is_none() {
                self.counts.default_path_angle += 1;
            }
            if r.threshold_crossing_height_ft.is_none() {
                self.counts.default_crossing_height += 1;
            }
            let half = self.half_width_nm * NM_M;
            let c = Corridor {
                kind: CK_APPROACH,
                thr_lat_e7: e7(r.threshold.lat),
                thr_lon_e7: e7(r.threshold.lon),
                out_bearing_deg: reverse_deg(course),
                length_m: faf_nm * NM_M,
                near_half_width_m: half,
                far_half_width_m: half,
                thr_elev_ft,
                faf_alt_ft,
                land_from_m: 0.0,
                pave_half_m: 0.0,
                far_elev_ft: thr_elev_ft,
                path_angle_deg: f.angle_deg.unwrap_or(DEFAULT_PATH_ANGLE_DEG),
                tch_ft: r.threshold_crossing_height_ft.map_or(DEFAULT_TCH_FT, |t| {
                    i32::try_from(t).unwrap_or(DEFAULT_TCH_FT)
                }),
            };
            let before = self.counts.approach_corridors;
            self.push(c, |k| &mut k.approach_corridors);
            if self.counts.approach_corridors > before {
                with_approach.insert(designator.to_string());
            }
        }
        // An approach that names no runway cannot be given a capture box.
        for p in ix.approaches_at(airport) {
            if p.runway.is_none() {
                self.counts.refused_approach_no_runway += 1;
            }
        }
        self.strips_and_departures(ix, apt, full, &with_approach);
    }

    /// The strips along runways and, for a named airport, the departure corridors.
    fn strips_and_departures(
        &mut self,
        ix: &Held,
        apt: &oa_arinc424::Airport,
        full: bool,
        with_approach: &BTreeSet<String>,
    ) {
        let airport = apt.ident.as_str();
        let no_sids = BTreeSet::new();
        let sids = if full {
            ix.sid_runways.get(airport).unwrap_or(&no_sids)
        } else {
            &no_sids
        };
        let any_approach: BTreeSet<&str> = ix
            .approaches_at(airport)
            .iter()
            .filter_map(|p| p.runway.as_deref())
            .collect();
        for r in ix.runways_at(airport) {
            let designator = runway_designator(r);
            let reverse_of_approach =
                opposite_designator(designator).is_some_and(|o| any_approach.contains(o.as_str()));
            let departs = full && (reverse_of_approach || sids.contains(designator));
            if !(departs || with_approach.contains(designator)) {
                continue;
            }
            let course = landing_course(ix, apt, r, designator);
            let (Some(course), Some(elev)) =
                (course, r.threshold_elevation_ft.or(apt.elevation_ft))
            else {
                if course.is_none() {
                    self.counts.refused_runway_no_direction += 1;
                } else {
                    self.counts.refused_runway_no_elevation += 1;
                }
                continue;
            };
            // The elevation at the far end: the other end's threshold elevation; where the CIFP
            // has none, the higher of this threshold and the airport elevation.
            let far_elev_ft = opposite_designator(designator)
                .and_then(|o| {
                    ix.runways_at(airport)
                        .iter()
                        .find(|x| runway_designator(x) == o)
                        .and_then(|o| o.threshold_elevation_ft)
                })
                .unwrap_or_else(|| elev.max(apt.elevation_ft.unwrap_or(elev)));
            // From the landing threshold to the physical far end: the CIFP length is the whole
            // runway as NASR gives it, the displaced part included, and the landing threshold is
            // the displaced one, so the far end is the length less the displacement.
            let run_m =
                (f64::from(r.length_ft) - f64::from(r.displaced_threshold_ft)).max(1.0) * FT_M;
            let width_ft = r.width_ft.map_or(DEFAULT_RUNWAY_WIDTH_FT, f64::from);
            let half_m = width_ft * FT_M / 2.0 + RUNWAY_MARGIN_NM * NM_M;
            let (lat, lon) = (r.threshold.lat, r.threshold.lon);
            let (slat, slon) = moved(lat, lon, reverse_deg(course), RUNWAY_OVERLAP_M);
            self.push(
                Corridor {
                    kind: CK_RUNWAY,
                    thr_lat_e7: e7(slat),
                    thr_lon_e7: e7(slon),
                    out_bearing_deg: oa_math::rem_euclid(course, 360.0),
                    length_m: run_m + RUNWAY_OVERLAP_M,
                    near_half_width_m: half_m,
                    far_half_width_m: half_m,
                    thr_elev_ft: elev,
                    faf_alt_ft: elev,
                    land_from_m: RUNWAY_OVERLAP_M,
                    pave_half_m: width_ft * FT_M / 2.0,
                    far_elev_ft,
                    path_angle_deg: DEFAULT_PATH_ANGLE_DEG,
                    tch_ft: DEFAULT_TCH_FT,
                },
                |k| &mut k.runway_corridors,
            );
            if !departs {
                continue;
            }
            let (dlat, dlon) = moved(lat, lon, course, run_m);
            self.push(
                Corridor {
                    kind: CK_DEPARTURE,
                    thr_lat_e7: e7(dlat),
                    thr_lon_e7: e7(dlon),
                    out_bearing_deg: oa_math::rem_euclid(course, 360.0),
                    length_m: DEPARTURE_NM * NM_M,
                    near_half_width_m: DEPARTURE_NEAR_HALF_WIDTH_NM * NM_M,
                    far_half_width_m: DEPARTURE_FAR_HALF_WIDTH_NM * NM_M,
                    thr_elev_ft: elev,
                    faf_alt_ft: elev,
                    land_from_m: 0.0,
                    pave_half_m: 0.0,
                    far_elev_ft: elev,
                    path_angle_deg: DEFAULT_PATH_ANGLE_DEG,
                    tch_ft: DEFAULT_TCH_FT,
                },
                |k| &mut k.departure_corridors,
            );
        }
    }
}

/// Degrees as 1e-7 degree, rounded (the core's position unit).
fn e7(deg: f64) -> i32 {
    oa_math::clamp_f64(oa_ieee::round(deg * 1.0e7), -2.0e9, 2.0e9) as i32
}

/// The terminal areas of every airport with an approach, sorted by latitude.
fn airport_areas(c: &Held, p: &CifpParams<'_>, counts: &mut CifpCounts) -> Vec<AirportArea> {
    let mut out: Vec<AirportArea> = Vec::new();
    for a in c.airports.iter().filter(|a| a.ifr_capable) {
        counts.airports_with_approach += 1;
        let Some(elev) = a.elevation_ft else {
            counts.refused_airport_no_elevation += 1;
            continue;
        };
        if out.len() >= p.max_airports {
            counts.refused_airport_capacity += 1;
            continue;
        }
        out.push(AirportArea {
            lat: a.position.lat,
            lon: a.position.lon,
            radius_m: p.airport_area_nm * NM_M,
            ceiling_ft: elev.saturating_add(p.airport_area_ceiling_ft_agl),
            clearance_ft: p.airport_area_clearance_ft,
        });
    }
    // Stable, so airports at one latitude keep the file's order.
    out.sort_by(|a, b| oa_math::cmp_canon_f64(a.lat, b.lat));
    counts.airport_areas = out.len() as u64;
    out
}

/// The airport areas and corridors of what was read. A named airport the file does not hold is an error: a
/// configuration naming it would otherwise run with no corridors, silently.
pub fn build(c: &Held, p: &CifpParams<'_>) -> Result<CifpBuild, String> {
    let mut counts = CifpCounts {
        refused_records: c.refused_records,
        ..CifpCounts::default()
    };
    let airports = airport_areas(c, p, &mut counts);
    let mut maker = Maker {
        half_width_nm: p.approach_half_width_nm,
        accepts: p.accepts,
        room: p.room,
        corridors: Vec::new(),
        counts,
    };
    for name in p.named {
        let Some(apt) = c
            .first_airport
            .get(name.as_str())
            .and_then(|&i| c.airports.get(i))
        else {
            return Err(format!("the CIFP has no airport {name}"));
        };
        maker.airport(c, apt, true);
    }
    if let Some((s, n, w, e)) = p.area {
        for a in &c.airports {
            let q = &a.position;
            if !a.ifr_capable
                || !(s..=n).contains(&q.lat)
                || !(w..=e).contains(&q.lon)
                || p.named.contains(&a.ident)
            {
                continue;
            }
            maker.airport(c, a, false);
        }
    }
    Ok(CifpBuild {
        airports,
        corridors: maker.corridors,
        counts: maker.counts,
    })
}

/// Hand-written ARINC 424 records for the tests of this module and of the loader: every record is
/// built here column by column, none is taken from the FAA's file.
#[cfg(test)]
pub(crate) mod records {
    #![allow(clippy::indexing_slicing)]

    /// A blank 132-column record of the primary kind with the customer area, the record number and
    /// the cycle set; `fields` are written at their 1-based columns.
    fn rec(fields: &[(usize, &str)]) -> String {
        let mut s = " ".repeat(132);
        put(&mut s, 1, "SUSA");
        put(&mut s, 124, "00001");
        put(&mut s, 129, "2611");
        for (col, text) in fields {
            put(&mut s, *col, text);
        }
        s
    }

    fn put(s: &mut String, col: usize, text: &str) {
        s.replace_range(col - 1..col - 1 + text.len(), text);
    }

    /// The header record of a file of `count` data records, cycle 2611.
    pub fn header(count: usize) -> String {
        let mut s = " ".repeat(132);
        put(&mut s, 1, "HDR01TESTCIFP");
        put(&mut s, 21, "001P0132");
        put(&mut s, 29, &format!("{count:07}"));
        put(&mut s, 36, "2611");
        s
    }

    /// An airport reference point (`lat` is `N41270000`, `lon` is `W087360000`); `elev` is the five
    /// columns of the elevation (`00600`) or blank.
    pub fn airport(ident: &str, ifr: char, lat: &str, lon: &str, elev: &str) -> String {
        rec(&[
            (5, "P"),
            (7, ident),
            (11, "K5"),
            (13, "A"),
            (22, "0"),
            (28, "050"),
            (31, &ifr.to_string()),
            (32, "H"),
            (33, lat),
            (42, lon),
            (52, "W0040"),
            (57, elev),
            (87, "NAR"),
            (94, "TEST AIRPORT"),
        ])
    }

    /// The fields of a spec: `-` is a blank field and `_` a space inside one.
    fn fields(spec: &str, n: usize) -> Vec<String> {
        let f: Vec<String> = spec
            .split_whitespace()
            .map(|t| {
                if t == "-" {
                    String::new()
                } else {
                    t.replace('_', " ")
                }
            })
            .collect();
        assert_eq!(f.len(), n, "{spec}");
        f
    }

    /// A runway threshold from `airport designator length bearing lat lon elevation tch width`:
    /// `designator` is `36`, `bearing` the four columns of the magnetic bearing in tenths (`3560`),
    /// `elevation` five columns, `tch` two and `width` three; each may be `-`.
    pub fn runway(spec: &str) -> String {
        let f = fields(spec, 9);
        rec(&[
            (5, "P"),
            (7, &f[0]),
            (11, "K5"),
            (13, "G"),
            (14, &format!("RW{}", f[1])),
            (22, "0"),
            (23, &f[2]),
            (28, &f[3]),
            (33, &f[4]),
            (42, &f[5]),
            (67, &f[6]),
            (72, "0000"),
            (76, &f[7]),
            (78, &f[8]),
            (87, "NAR"),
        ])
    }

    /// A terminal waypoint of an airport.
    pub fn waypoint(airport: &str, ident: &str, lat: &str, lon: &str) -> String {
        rec(&[
            (5, "P"),
            (7, airport),
            (11, "K5"),
            (13, "C"),
            (14, ident),
            (20, "K5"),
            (22, "0"),
            (27, "W"),
            (33, lat),
            (42, lon),
            (87, "NAR"),
        ])
    }

    /// One leg from `airport kind ident route_type transition seq fix description alt_desc alt1
    /// angle`: `kind` is `F` for an approach, `D` for a SID or `E` for a STAR, `seq` three digits,
    /// `fix` the identifier of a terminal waypoint of the airport (`ID:EA` names an enroute
    /// waypoint, `ID:PN` a terminal NDB, `ID:DB` an NDB and `ID:D_` a VOR), `description` columns 40-43,
    /// `alt_desc` column 83, `alt1` columns 85-89 and `angle` columns 103-106 (`-300`); each may be
    /// `-` for blank.
    pub fn leg(spec: &str) -> String {
        let f = fields(spec, 11);
        let (fix, codes) = f[6].split_once(':').unwrap_or((&f[6], "PC"));
        let codes = codes.replace('_', " ");
        let mut fields = vec![
            (5, "P"),
            (7, &*f[0]),
            (11, "K5"),
            (13, &*f[1]),
            (14, &*f[2]),
            (20, &*f[3]),
            (21, &*f[4]),
            (27, &*f[5]),
            (39, "0"),
            (40, &*f[7]),
            (48, "TF"),
            (83, &*f[8]),
            (85, &*f[9]),
            (103, &*f[10]),
        ];
        if !fix.is_empty() {
            fields.extend([(30, fix), (35, "K5"), (37, &codes)]);
        }
        rec(&fields)
    }

    /// A fix a leg can name, from `kind airport ident lat lon`: `EA` an enroute waypoint, `PN` a
    /// terminal NDB of the airport, `DB` an NDB, `D_` a VOR and `DM` a DME with no VOR.
    pub fn fix(spec: &str) -> String {
        let f = fields(spec, 5);
        let mut fields = vec![(5, &f[0][..1]), (22, "0"), (87, "NAR")];
        // A DME alone (`DM`) has its position in the DME's columns, the VOR's blank.
        let at = if f[0] == "DM" { (56, 65) } else { (33, 42) };
        fields.extend([(at.0, &*f[3]), (at.1, &*f[4])]);
        match f[0].as_str() {
            "EA" => fields.extend([(6, "A"), (7, "ENRT"), (14, &*f[2]), (20, "K5")]),
            "PN" => fields.extend([(6, "N"), (7, &*f[1]), (11, "K5"), (14, &*f[2]), (20, "K5")]),
            "DB" => fields.extend([(6, "B"), (14, &*f[2]), (20, "K5")]),
            _ => fields.extend([(14, &*f[2]), (20, "K5")]),
        }
        rec(&fields)
    }

    /// The file: its header and `body`.
    pub fn file(body: &[String]) -> Vec<u8> {
        let mut out = header(body.len());
        for line in body {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        out.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::float_cmp
    )]
    use super::records::{airport, file, fix, leg, runway, waypoint};
    use super::*;
    use crate::msaw_provider::floors::AirportArea;

    const MPD: f64 = 111_194.926_644_558_74;

    /// The great-circle distance and initial bearing, written out again with `std` maths.
    fn dist_bearing(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
        let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
        let dlon = (b.1 - a.1).to_radians();
        let h =
            ((la2 - la1) / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlon / 2.0).sin().powi(2);
        let d = 2.0 * h.sqrt().asin() * 6_371_000.0;
        let y = dlon.sin() * la2.cos();
        let x = la1.cos() * la2.sin() - la1.sin() * la2.cos() * dlon.cos();
        (d, y.atan2(x).to_degrees().rem_euclid(360.0))
    }

    fn e7(v: f64) -> i32 {
        (v * 1e7).round() as i32
    }

    /// KTST (two runways, 18/36 and 09/27, four approaches) and a handful of airports that each
    /// exercise one reason; every record is built by hand.
    fn lines() -> Vec<String> {
        let a = |l: &str, c: &str| (l.to_string(), c.to_string());
        let _ = a;
        let mut v = vec![
            airport("KTST", 'Y', "N41270000", "W087330000", "00600"),
            airport("KAAA", 'Y', "N40000000", "W087000000", "00500"),
            airport("KBBB", 'N', "N40300000", "W088000000", "00400"),
            airport("KCCC", 'Y', "N39000000", "W086000000", ""),
            airport("KDDD", 'Y', "N42000000", "W088000000", "00300"),
            airport("KEEE", 'Y', "N43000000", "W088000000", ""),
            airport("KFFF", 'Y', "N44000000", "W088000000", "00300"),
        ];
        v.extend([
            runway("KTST 36 06000 3560 N41240000 W087300000 00610 55 150"),
            runway("KTST 18 06000 1760 N41300000 W087300000 00600 50 150"),
            runway("KTST 09 05000 0860 N41270000 W087360000 00605 - 100"),
            runway("KTST 27 05000 2660 N41270000 W087330000 00603 50 100"),
            runway("KAAA 09 05000 0900 N40000000 W087050000 00500 50 100"),
            runway("KAAA 27 05000 2700 N40000000 W087000000 00500 50 100"),
            runway("KDDD 01 05000 - N41500000 W088000000 00300 50 100"),
            runway("KEEE 01 05000 0100 N42500000 W088000000 - 50 100"),
            runway("KFFF 01 05000 0100 N43500000 W088000000 00300 50 100"),
        ]);
        v.extend([
            waypoint("KTST", "FAF36", "N41202400", "W087300000"),
            waypoint("KTST", "FAF9A", "N41270000", "W087430000"),
            waypoint("KTST", "FAF9B", "N41270000", "W087400000"),
            waypoint("KDDD", "FAFDD", "N41450000", "W088000000"),
            waypoint("KEEE", "FAFEE", "N42450000", "W088000000"),
            waypoint("KFFF", "FAFFF", "N43450000", "W088000000"),
        ]);
        let dash = |s: &str| {
            if s.is_empty() {
                "-".to_string()
            } else {
                s.to_string()
            }
        };
        let faf = |apt: &str, id: &str, fix: &str, desc: &str, alt: &str, angle: &str| {
            vec![
                leg(&format!(
                    "{apt} F {id} I - 010 {fix} E__F {} {} -",
                    dash(desc),
                    dash(alt)
                )),
                leg(&format!("{apt} F {id} I - 020 - - - - {}", dash(angle))),
            ]
        };
        v.extend(faf("KTST", "I36", "FAF36", "@", "02500", "-300"));
        v.extend(faf("KTST", "I09", "FAF9A", "+", "03000", ""));
        v.extend(faf("KTST", "L09", "FAF9B", "@", "02600", ""));
        v.extend(faf("KTST", "I27", "NOWHR", "@", "03100", ""));
        v.extend(faf("KTST", "I18", "FAF36", "", "", ""));
        v.extend(faf("KTST", "VOR-A", "FAF36", "@", "02200", ""));
        v.extend(faf("KDDD", "I01", "FAFDD", "@", "02000", ""));
        v.extend(faf("KEEE", "I01", "FAFEE", "@", "02000", ""));
        v.extend(faf("KFFF", "I01", "FAFFF", "@", "02000", ""));
        for (id, rw) in [("TST1", "RW09"), ("TST2", "RW27B")] {
            v.push(leg(&format!("KAAA D {id} 4 {rw} 010 - - - - -")));
        }
        v
    }

    fn parse(lines: &[String]) -> Held {
        Held::read(file(lines).as_slice(), "test").unwrap()
    }

    fn params<'a>(named: &'a [String], accepts: &'a dyn Fn(&Corridor) -> bool) -> CifpParams<'a> {
        CifpParams {
            airport_area_nm: 5.0,
            airport_area_ceiling_ft_agl: 3000,
            airport_area_clearance_ft: 200,
            approach_half_width_nm: 1.0,
            named,
            area: None,
            room: 100,
            max_airports: 100,
            accepts,
        }
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| (*s).to_string()).collect()
    }

    fn built(named: &[&str]) -> CifpBuild {
        let cifp = parse(&lines());
        assert_eq!(cifp.refused_records, 0);
        build(&cifp, &params(&names(named), &|_| true)).unwrap()
    }

    fn near(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    // REQ: OA-MSAW-059
    #[test]
    fn each_airport_with_an_approach_and_an_elevation_has_a_circle_sorted_by_latitude() {
        let b = built(&[]);
        let area = |lat: f64, lon: f64, elev: i32| AirportArea {
            lat,
            lon,
            radius_m: 5.0 * 1852.0,
            ceiling_ft: elev + 3000,
            clearance_ft: 200,
        };
        let want = vec![
            area(40.0, -87.0, 500),
            area(41.45, -87.55, 600),
            area(42.0, -88.0, 300),
            area(44.0, -88.0, 300),
        ];
        assert_eq!(b.airports.len(), want.len());
        for (got, want) in b.airports.iter().zip(&want) {
            assert!(
                near(got.lat, want.lat, 1e-9) && near(got.lon, want.lon, 1e-9),
                "{got:?}"
            );
            assert_eq!(
                (got.radius_m, got.ceiling_ft, got.clearance_ft),
                (want.radius_m, want.ceiling_ft, want.clearance_ft)
            );
        }
        // Seven airports: one has no approach (KBBB), two have no elevation (KCCC, KEEE).
        assert_eq!(b.counts.airports_with_approach, 6);
        assert_eq!(b.counts.airport_areas, 4);
        assert_eq!(b.counts.refused_airport_no_elevation, 2);
        assert_eq!(b.counts.refused_airport_capacity, 0);
        assert!(b.corridors.is_empty());
    }

    // REQ: OA-MSAW-059
    #[test]
    fn the_areas_stop_at_the_room_and_the_rest_are_counted() {
        let cifp = parse(&lines());
        let none: [String; 0] = [];
        let mut p = params(&none, &|_| true);
        p.max_airports = 3;
        let b = build(&cifp, &p).unwrap();
        assert_eq!(b.airports.len(), 3);
        assert_eq!(b.counts.refused_airport_capacity, 1);
        assert_eq!(b.counts.airport_areas, 3);
        p.max_airports = 4;
        let b = build(&cifp, &p).unwrap();
        assert_eq!(
            (b.airports.len(), b.counts.refused_airport_capacity),
            (4, 0)
        );
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_approach_to_runway_36_is_the_strip_from_its_threshold_to_the_fix() {
        let b = built(&["KTST"]);
        let c = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lat_e7 == e7(41.4))
            .unwrap();
        let faf_m = 0.06 * MPD;
        assert_eq!((c.thr_lon_e7, c.out_bearing_deg), (e7(-87.5), 180.0));
        assert!(near(c.length_m, faf_m, 1e-3), "{}", c.length_m);
        assert_eq!((c.near_half_width_m, c.far_half_width_m), (1852.0, 1852.0));
        assert_eq!(
            (c.thr_elev_ft, c.faf_alt_ft, c.far_elev_ft),
            (610, 2500, 610)
        );
        assert_eq!((c.land_from_m, c.pave_half_m), (0.0, 0.0));
        assert_eq!((c.path_angle_deg, c.tch_ft), (3.0, 55));
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_runway_strip_and_the_departure_corridor_of_runway_36_are_where_the_runway_is() {
        let b = built(&["KTST"]);
        let strip = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_RUNWAY && c.thr_lon_e7 == e7(-87.5) && c.out_bearing_deg == 0.0)
            .unwrap();
        // It begins 1 NM outside the threshold (south of it) and runs the 6,000 ft of the runway.
        assert!(near(
            f64::from(strip.thr_lat_e7),
            (41.4 - 1852.0 / MPD) * 1e7,
            1.0
        ));
        assert!(near(strip.length_m, 6000.0 * 0.3048 + 1852.0, 1e-9));
        let half = 150.0 * 0.3048 / 2.0 + 0.3 * 1852.0;
        assert!(near(strip.near_half_width_m, half, 1e-9));
        assert_eq!(strip.far_half_width_m, strip.near_half_width_m);
        assert!(near(strip.pave_half_m, 150.0 * 0.3048 / 2.0, 1e-9));
        assert_eq!(
            (strip.land_from_m, strip.thr_elev_ft, strip.faf_alt_ft),
            (1852.0, 610, 610)
        );
        // The far end is the other end's threshold elevation.
        assert_eq!(
            (strip.far_elev_ft, strip.path_angle_deg, strip.tch_ft),
            (600, 3.0, 50)
        );
        let dep = b
            .corridors
            .iter()
            .find(|c| {
                c.kind == CK_DEPARTURE && c.thr_lon_e7 == e7(-87.5) && c.out_bearing_deg == 0.0
            })
            .unwrap();
        assert!(near(
            f64::from(dep.thr_lat_e7),
            (41.4 + 6000.0 * 0.3048 / MPD) * 1e7,
            1.0
        ));
        assert_eq!(dep.length_m, 5.0 * 1852.0);
        assert_eq!(
            (dep.near_half_width_m, dep.far_half_width_m),
            (0.3 * 1852.0, 2.0 * 1852.0)
        );
        assert_eq!(
            (dep.thr_elev_ft, dep.faf_alt_ft, dep.far_elev_ft),
            (610, 610, 610)
        );
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_lowest_fix_altitude_of_a_runway_end_gives_its_corridor_and_its_distance() {
        let b = built(&["KTST"]);
        let thr = (41.45, -87.6);
        let c = b
            .corridors
            .iter()
            .find(|c| {
                c.kind == CK_APPROACH && c.thr_lat_e7 == e7(41.45) && c.thr_lon_e7 == e7(-87.6)
            })
            .unwrap();
        // I09 (3,000 ft at a fix 5.25 NM out) and L09 (2,600 ft at one 3.0 NM out): L09 is lower.
        let (faf, _) = dist_bearing(thr, (41.45, -87.0 - 2.0 / 3.0));
        let (_, course) = dist_bearing(thr, (41.45, -87.55));
        assert!(near(c.length_m, faf, 1.0), "{} {faf}", c.length_m);
        assert!(near(faf / 1852.0, 3.0, 0.05));
        assert_eq!(c.faf_alt_ft, 2600);
        assert!(
            near(c.out_bearing_deg, course + 180.0, 1e-6),
            "{}",
            c.out_bearing_deg
        );
        // East along a parallel of 41.45 N starts a little north of due east.
        assert!(near(course, 89.9835, 0.001), "{course}");
        assert_eq!((c.thr_elev_ft, c.tch_ft, c.path_angle_deg), (605, 50, 3.0));
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_fix_the_file_does_not_place_takes_5_nm_and_is_counted() {
        let b = built(&["KTST"]);
        let c = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lon_e7 == e7(-87.55))
            .unwrap();
        assert_eq!(
            (c.length_m, c.faf_alt_ft, c.thr_elev_ft),
            (5.0 * 1852.0, 3100, 603)
        );
        // The fix of 09 is 3.0 NM out and that of 36 is 3.6 NM: only I27's is not placed.
        assert_eq!(
            (
                b.counts.default_fix_unplaced,
                b.counts.default_fix_too_near,
                b.counts.default_fix_beyond_5_nm
            ),
            (1, 0, 0)
        );
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_fix_nearer_than_1_nm_or_farther_than_5_takes_5_nm_and_is_counted_apart() {
        // With L09 gone, I09's fix is 5.25 NM out; moved to 0.45 NM it is too near.
        let mut v = lines();
        v.retain(|l| !l.contains("L09"));
        let cifp = parse(&v);
        let named = names(&["KTST"]);
        let b = build(&cifp, &params(&named, &|_| true)).unwrap();
        let c = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lon_e7 == e7(-87.6))
            .unwrap();
        assert_eq!((c.length_m, c.faf_alt_ft), (5.0 * 1852.0, 3000));
        assert_eq!(
            (
                b.counts.default_fix_unplaced,
                b.counts.default_fix_too_near,
                b.counts.default_fix_beyond_5_nm
            ),
            (1, 0, 1)
        );
        let mut v = lines();
        v.retain(|l| !l.contains("L09"));
        for l in &mut v {
            if l.contains("FAF9A") && l.as_bytes()[12] == b'C' {
                l.replace_range(32..51, "N41270000W087363600");
            }
        }
        let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
        assert_eq!(
            (
                b.counts.default_fix_unplaced,
                b.counts.default_fix_too_near,
                b.counts.default_fix_beyond_5_nm
            ),
            (1, 1, 0)
        );
        let c = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lon_e7 == e7(-87.6))
            .unwrap();
        assert_eq!(c.length_m, 5.0 * 1852.0);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_default_angle_and_crossing_height_are_taken_and_counted() {
        let b = built(&["KTST"]);
        // 09 and 27 publish no final angle; 09 has no crossing height.
        assert_eq!(b.counts.default_path_angle, 2);
        assert_eq!(b.counts.default_crossing_height, 1);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_corridors_of_a_named_airport_are_counted_by_kind_with_each_reason_for_those_left_out() {
        let b = built(&["KTST"]);
        let c = b.counts;
        assert_eq!(c.airports_in_scope, 1);
        // Approaches to 36, 09 and 27; 18 has a fix with no altitude; VOR-A names no runway.
        assert_eq!(
            (c.approach_corridors, c.refused_runway_no_fix_altitude),
            (3, 1)
        );
        assert_eq!(c.refused_approach_no_runway, 1);
        // A strip for each runway end that has an approach or departs, and a departure corridor
        // from each end whose opposite has an approach (all four).
        assert_eq!((c.runway_corridors, c.departure_corridors), (4, 4));
        assert_eq!(b.corridors.len(), 11);
        assert_eq!(
            (c.refused_corridor_invalid, c.refused_corridor_capacity),
            (0, 0)
        );
        assert_eq!(c.refused_records, 0);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_sid_runway_transition_gives_a_departure_corridor_and_b_names_both_runways() {
        let b = built(&["KAAA"]);
        // RW09 and RW27B (a parallel pair, so 27 and its three side variants): both runways of
        // KAAA depart; no approach, so no approach corridor.
        assert_eq!(b.counts.approach_corridors, 0);
        assert_eq!(
            (b.counts.runway_corridors, b.counts.departure_corridors),
            (2, 2)
        );
        let deps: Vec<f64> = b
            .corridors
            .iter()
            .filter(|c| c.kind == CK_DEPARTURE)
            .map(|c| c.out_bearing_deg)
            .collect();
        assert_eq!(deps.len(), 2);
        assert!(
            deps.iter().any(|b| near(*b, 90.0, 0.05)) && deps.iter().any(|b| near(*b, 270.0, 0.05))
        );
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_runway_end_with_no_direction_or_no_elevation_has_no_corridor_and_is_counted() {
        let b = built(&["KDDD", "KEEE"]);
        // KDDD runway 01: no opposite end and no magnetic bearing. KEEE: no elevation anywhere.
        assert_eq!(b.counts.refused_runway_no_direction, 1);
        assert_eq!(b.counts.refused_runway_no_elevation, 1);
        assert!(b.corridors.is_empty());
        assert_eq!(b.counts.airports_in_scope, 2);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_magnetic_bearing_and_variation_give_the_course_where_the_other_end_is_not_in_the_file() {
        let b = built(&["KFFF"]);
        let c = b.corridors.iter().find(|c| c.kind == CK_APPROACH).unwrap();
        // 010 magnetic and 4 degrees west: 006 true, so the approach lies out toward 186.
        assert!(
            near(c.out_bearing_deg, 186.0, 1e-9),
            "{}",
            c.out_bearing_deg
        );
        assert_eq!(c.length_m, 5.0 * 1852.0);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn with_an_area_every_airport_in_it_gets_approach_corridors_and_strips_but_no_departures() {
        let cifp = parse(&lines());
        let none: [String; 0] = [];
        let mut p = params(&none, &|_| true);
        p.area = Some((41.0, 42.0, -88.0, -87.0));
        let b = build(&cifp, &p).unwrap();
        // KTST only (KDDD is on the edge at 42.0 north and counts): three approaches there.
        assert_eq!(b.counts.departure_corridors, 0);
        assert_eq!(b.counts.approach_corridors, 3);
        assert_eq!(b.counts.runway_corridors, 3);
        assert_eq!(b.counts.airports_in_scope, 2);
        // A named airport is not made twice.
        let named = names(&["KTST"]);
        let mut p = params(&named, &|_| true);
        p.area = Some((41.0, 42.0, -88.0, -87.0));
        let b = build(&cifp, &p).unwrap();
        assert_eq!(b.counts.approach_corridors, 3);
        assert_eq!(b.counts.airports_in_scope, 2);
        assert_eq!(b.counts.departure_corridors, 4);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_corridor_the_core_refuses_and_one_past_the_room_are_counted_not_made() {
        let cifp = parse(&lines());
        let named = names(&["KTST"]);
        let b = build(&cifp, &params(&named, &|c| c.kind != CK_RUNWAY)).unwrap();
        assert_eq!(b.counts.refused_corridor_invalid, 4);
        assert_eq!(b.corridors.len(), 7);
        let mut p = params(&named, &|_| true);
        p.room = 5;
        let b = build(&cifp, &p).unwrap();
        assert_eq!(b.corridors.len(), 5);
        assert_eq!(b.counts.refused_corridor_capacity, 6);
        p.room = 11;
        assert_eq!(
            build(&cifp, &p).unwrap().counts.refused_corridor_capacity,
            0
        );
    }

    // REQ: OA-MSAW-060
    #[test]
    fn an_airport_the_file_does_not_hold_is_an_error() {
        let cifp = parse(&lines());
        let named = names(&["KNOPE"]);
        let e = build(&cifp, &params(&named, &|_| true)).unwrap_err();
        assert!(e.contains("KNOPE"), "{e}");
    }

    // REQ: OA-MSAW-059, OA-MSAW-060
    #[test]
    fn a_record_the_parser_refuses_is_counted_and_its_airport_is_left_out() {
        let mut v = lines();
        // A latitude that is not one, and a second bad record; KAAA's reference point is the first.
        v[1] = airport("KAAA", 'Y', "N4A000000", "W087000000", "00500");
        v.push(airport("KGGG", 'Y', "N4B000000", "W087000000", "00500"));
        let cifp = parse(&v);
        assert_eq!(cifp.refused_records, 2);
        let none: [String; 0] = [];
        let b = build(&cifp, &params(&none, &|_| true)).unwrap();
        assert_eq!(b.counts.refused_records, 2);
        assert_eq!(b.airports.len(), 3);
    }

    // REQ: OA-MSAW-059, OA-MSAW-060
    #[test]
    fn the_records_the_parser_kept_no_room_for_are_counted_too() {
        let mut v = lines();
        // 1,003 refused records: the parser lists 1,000 of them and counts three more.
        for _ in 0..1003 {
            v.push(airport("KBAD", 'Y', "N4A000000", "W087000000", "00500"));
        }
        let cifp = parse(&v);
        assert_eq!(cifp.refused_records, 1003);
        let none: [String; 0] = [];
        let b = build(&cifp, &params(&none, &|_| true)).unwrap();
        assert_eq!(b.counts.refused_records, 1003);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_runway_an_approach_names_is_its_two_digits_and_side_and_the_other_end_is_18_apart() {
        for (id, want) in [
            ("I04R", Some("04R")),
            ("R22L-Z", Some("22L")),
            ("L09", Some("09")),
            ("I18C", Some("18C")),
            ("I36X", Some("36")),
            ("VOR-A", None),
            ("V", None),
            ("", None),
            ("I1", None),
            ("IA9", None),
            ("I9A", None),
        ] {
            assert_eq!(approach_runway(id).as_deref(), want, "{id}");
        }
        for (d, want) in [
            ("04L", Some("22R")),
            ("22R", Some("04L")),
            ("18C", Some("36C")),
            ("36", Some("18")),
            ("01", Some("19")),
            ("18", Some("36")),
            ("19", Some("01")),
            ("00", None),
            ("37", None),
            ("09X", None),
            ("N", None),
            ("", None),
        ] {
            assert_eq!(opposite_designator(d).as_deref(), want, "{d}");
        }
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_floor_of_a_leg_is_the_lower_bound_and_an_at_or_below_altitude_is_none() {
        use oa_arinc424::{Altitude, AltitudeDescription as D};
        let l = |d: Option<D>, a1: Option<Altitude>, a2: Option<Altitude>| {
            let cifp = oa_arinc424::parse_bytes(&file(&lines()), "test").unwrap();
            let mut leg = cifp.procedures[0].routes[0].legs[0].clone();
            leg.altitude_description = d;
            leg.altitude1 = a1;
            leg.altitude2 = a2;
            leg_floor_ft(&leg)
        };
        let f = |v| Some(Altitude::Feet(v));
        assert_eq!(l(Some(D::At), f(2500), None), Some(2500));
        assert_eq!(l(Some(D::AtOrAbove), f(2500), None), Some(2500));
        assert_eq!(l(None, f(2500), None), Some(2500));
        assert_eq!(l(Some(D::Other('G')), f(2500), f(1)), Some(2500));
        assert_eq!(l(Some(D::Other('J')), f(2500), None), Some(2500));
        assert_eq!(l(Some(D::Between), f(3000), f(2200)), Some(2200));
        assert_eq!(l(Some(D::Between), f(3000), None), Some(3000));
        assert_eq!(l(Some(D::AtOrBelow), f(2500), None), None);
        assert_eq!(l(Some(D::Other('X')), f(2500), None), None);
        assert_eq!(
            l(Some(D::At), Some(Altitude::FlightLevel(30)), None),
            Some(3000)
        );
        assert_eq!(l(Some(D::At), Some(Altitude::Ground), None), None);
        assert_eq!(l(Some(D::At), None, None), None);
    }

    /// A file of one airport `KANG` (runway 36 at 40.0 N, its opposite end 18 at 40.1 N) with the
    /// approach legs given, each as a spec of `leg`.
    fn kang(approach_legs: &[&str]) -> Held {
        let mut v = vec![
            airport("KANG", 'Y', "N40030000", "W090000000", "00100"),
            runway("KANG 36 05000 - N40000000 W090000000 00100 50 100"),
            runway("KANG 18 05000 - N40060000 W090000000 00100 50 100"),
        ];
        v.extend(approach_legs.iter().map(|l| leg(l)));
        parse(&v)
    }

    fn kang_corridors(c: &Held) -> CifpBuild {
        let named = names(&["KANG"]);
        build(c, &params(&named, &|_| true)).unwrap()
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_final_angle_is_the_lowest_one_from_the_fix_on_in_the_usable_range() {
        let angle_of = |angle: &str| {
            let b = kang_corridors(&kang(&[
                "KANG F I36 I - 010 NOWHR E__F @ 02500 -",
                &format!("KANG F I36 I - 020 - - - - {angle}"),
            ]));
            let c = b.corridors.iter().find(|c| c.kind == CK_APPROACH).unwrap();
            (c.path_angle_deg, b.counts.default_path_angle)
        };
        // The range is 2 to 6 degrees, both ends in; anything else is a step-down, no angle (the
        // file codes 0.00) or a fault.
        assert_eq!(angle_of("-200"), (2.0, 0));
        assert_eq!(angle_of("-600"), (6.0, 0));
        assert_eq!(angle_of("-300"), (3.0, 0));
        for out in ["-199", "-601", "-891", "+300", "+000", "-000", "-"] {
            assert_eq!(angle_of(out), (3.0, 1), "{out}");
        }
        // Several angles on the legs of one approach after the fix: the lowest is taken.
        let b = kang_corridors(&kang(&[
            "KANG F I36 I - 010 NOWHR E__F @ 02500 -",
            "KANG F I36 I - 020 - - - - -300",
            "KANG F I36 I - 030 - - - - -280",
            "KANG F I36 I - 040 - - - - -350",
        ]));
        let c = b.corridors.iter().find(|c| c.kind == CK_APPROACH).unwrap();
        assert_eq!(c.path_angle_deg, 2.8);
        // Several approaches to one end and a step-down before the fix: the lowest of the final
        // legs counts, the step-down (2.5, in range) before the fix does not.
        let b = kang_corridors(&kang(&[
            "KANG F I36 I - 005 - - - - -250",
            "KANG F I36 I - 010 NOWHR E__F @ 02500 -",
            "KANG F I36 I - 020 - - - - -300",
            "KANG F R36 I - 010 NOWHR E__F @ 02600 -",
            "KANG F R36 I - 020 - - - - -350",
            "KANG F L36 I - 010 NOWHR E__F @ 02700 -",
            "KANG F L36 I - 020 - - - - -280",
        ]));
        let c = b.corridors.iter().find(|c| c.kind == CK_APPROACH).unwrap();
        assert_eq!(c.path_angle_deg, 2.8);
        assert_eq!(b.counts.default_path_angle, 0);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_approach_bearing_is_the_reverse_of_the_landing_course() {
        for (course, want) in [
            (0.0, 180.0),
            (179.5, 359.5),
            (180.0, 0.0),
            (359.0, 179.0),
            (270.5, 90.5),
        ] {
            assert_eq!(reverse_deg(course), want, "{course}");
        }
        // Landing north on 18's opposite (36) the course is 0 and the approach lies toward 180;
        // landing south on 18 the course is exactly 180 and the approach lies toward 0.
        let b = kang_corridors(&kang(&[
            "KANG F I36 I - 010 NOWHR E__F @ 02500 -",
            "KANG F I18 I - 010 NOWHR E__F @ 02500 -",
        ]));
        let at = |lat: f64| {
            b.corridors
                .iter()
                .find(|c| c.kind == CK_APPROACH && c.thr_lat_e7 == e7(lat))
                .unwrap()
        };
        assert_eq!(at(40.0).out_bearing_deg, 180.0);
        assert_eq!(at(40.1).out_bearing_deg, 0.0);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_tie_in_fix_altitude_keeps_the_first_approach_and_its_distance() {
        let mut v = lines();
        // I09 now publishes 2,600 ft too: the same as L09, which comes after it.
        for l in &mut v {
            if l.contains("FI09") && l.contains("03000") {
                l.replace_range(84..89, "02600");
            }
        }
        let named = names(&["KTST"]);
        let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
        let c = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lon_e7 == e7(-87.6))
            .unwrap();
        // I09's fix is 5.25 NM out (so 5 NM is taken); L09's would be 3.0 NM.
        assert_eq!((c.length_m, c.faf_alt_ft), (5.0 * 1852.0, 2600));
    }

    // REQ: OA-MSAW-060
    #[test]
    fn the_strip_and_departure_of_an_east_west_runway_are_placed_along_its_course() {
        let b = built(&["KTST"]);
        let thr = (41.45, -87.6);
        let (_, course) = dist_bearing(thr, (41.45, -87.55));
        let along = |from: (f64, f64), deg: f64, m: f64| {
            let r = deg.to_radians();
            (
                from.0 + m * r.cos() / MPD,
                from.1 + m * r.sin() / (MPD * from.0.to_radians().cos()),
            )
        };
        let find = |kind: u8| {
            b.corridors
                .iter()
                .find(|c| c.kind == kind && near(c.out_bearing_deg, course, 1e-6))
                .unwrap()
        };
        let want = along(thr, course + 180.0, 1852.0);
        let strip = find(CK_RUNWAY);
        assert!(near(f64::from(strip.thr_lat_e7), want.0 * 1e7, 1.0));
        assert!(near(f64::from(strip.thr_lon_e7), want.1 * 1e7, 1.0));
        let want = along(thr, course, 5000.0 * 0.3048);
        let dep = find(CK_DEPARTURE);
        assert!(near(f64::from(dep.thr_lat_e7), want.0 * 1e7, 1.0));
        assert!(near(f64::from(dep.thr_lon_e7), want.1 * 1e7, 1.0));
        // Runway 27's approach lies back toward the east of its threshold.
        let (_, course27) = dist_bearing((41.45, -87.55), thr);
        let a27 = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lon_e7 == e7(-87.55))
            .unwrap();
        assert!(near(a27.out_bearing_deg, course27 - 180.0, 1e-6));
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_fix_of_every_kind_a_leg_can_name_is_placed_from_its_own_table() {
        let mut v = vec![airport("KXYZ", 'Y', "N40000000", "W090000000", "00100")];
        // Four runways with no opposite end, each approached to a fix 0.05 degree (3.0 NM) north
        // of its threshold, of one of the four kinds: enroute waypoint, terminal NDB, NDB, VOR.
        for (rw, bearing, lon, id, kind) in [
            ("04", "0400", "W090000000", "EAFIX", "EA"),
            ("09", "0900", "W089000000", "PNFX", "PN"),
            ("13", "1300", "W088000000", "DBFX", "DB"),
            ("22", "2200", "W087000000", "VORX", "D_"),
        ] {
            v.push(runway(&format!(
                "KXYZ {rw} 05000 {bearing} N40000000 {lon} 00100 50 100"
            )));
            v.push(fix(&format!("{kind} KXYZ {id} N40030000 {lon}")));
            let code = kind.trim_end_matches('_');
            let code = if code.len() == 1 {
                format!("{code}_")
            } else {
                code.to_string()
            };
            v.push(leg(&format!(
                "KXYZ F I{rw} I - 010 {id}:{code} E__F @ 02500 -"
            )));
        }
        let named = names(&["KXYZ"]);
        let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
        assert_eq!(b.counts.approach_corridors, 4);
        assert_eq!(
            (
                b.counts.default_fix_unplaced,
                b.counts.default_fix_too_near,
                b.counts.default_fix_beyond_5_nm
            ),
            (0, 0, 0)
        );
        let want = 0.05 * MPD;
        for c in b.corridors.iter().filter(|c| c.kind == CK_APPROACH) {
            assert!(near(c.length_m, want, 1.0), "{}", c.length_m);
        }
    }

    /// An airport with one runway per approach, each approach to the fix `spec` names (`EA` and
    /// the like, as the legs write it) 0.05 degree (3 NM) north of its threshold; the fix is in the
    /// file only where `put` is `Some`.
    fn approach_to(spec: &str, put: Option<&str>) -> CifpBuild {
        let mut v = vec![
            airport("KXYZ", 'Y', "N40000000", "W090000000", "00100"),
            runway("KXYZ 04 05000 0400 N40000000 W090000000 00100 50 100"),
        ];
        if let Some(kind) = put {
            v.push(fix(&format!("{kind} KXYZ FIXA N40030000 W090000000")));
        }
        v.push(leg(&format!("KXYZ F I04 I - 010 {spec} E__F @ 02500 -")));
        let named = names(&["KXYZ"]);
        build(&parse(&v), &params(&named, &|_| true)).unwrap()
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_fix_left_unplaced_is_counted_under_the_table_it_would_be_in() {
        let reasons = |c: CifpCounts| {
            [
                c.default_fix_unplaced,
                c.unplaced_fix_not_named,
                c.unplaced_terminal_waypoint,
                c.unplaced_enroute_waypoint,
                c.unplaced_navaid,
                c.unplaced_other_section,
            ]
        };
        // The file holds the fix: placed, nothing counted.
        assert_eq!(reasons(approach_to("FIXA:EA", Some("EA")).counts), [0; 6]);
        // The leg names no fix, or one the file lacks in each table, or one in a section the
        // loader does not place (a localizer): 5 NM is taken and the reason is counted once.
        for (spec, want) in [
            ("-", [1, 1, 0, 0, 0, 0]),
            ("FIXA:PC", [1, 0, 1, 0, 0, 0]),
            ("FIXA:EA", [1, 0, 0, 1, 0, 0]),
            ("FIXA:PN", [1, 0, 0, 0, 1, 0]),
            ("FIXA:DB", [1, 0, 0, 0, 1, 0]),
            ("FIXA:D_", [1, 0, 0, 0, 1, 0]),
            ("FIXA:PI", [1, 0, 0, 0, 0, 1]),
            ("RW99:PG", [1, 0, 0, 0, 0, 1]),
        ] {
            let b = approach_to(spec, None);
            assert_eq!(reasons(b.counts), want, "{spec}");
            let c = b.corridors.iter().find(|c| c.kind == CK_APPROACH).unwrap();
            assert_eq!(c.length_m, 5.0 * 1852.0, "{spec}");
        }
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_fix_of_a_dme_alone_and_a_runway_threshold_are_placed() {
        let want = 0.05 * MPD;
        // A DME with no VOR position is placed from the DME's.
        let b = approach_to("FIXA:D_", Some("DM"));
        assert_eq!(b.counts.default_fix_unplaced, 0);
        let c = b.corridors.iter().find(|c| c.kind == CK_APPROACH).unwrap();
        assert!(near(c.length_m, want, 1.0), "{}", c.length_m);
        // A runway threshold named as the fix (`RW22`, 3 NM from 04's threshold).
        let v = vec![
            airport("KXYZ", 'Y', "N40000000", "W090000000", "00100"),
            runway("KXYZ 04 05000 0400 N40000000 W090000000 00100 50 100"),
            runway("KXYZ 22 05000 2200 N40030000 W090000000 00100 50 100"),
            leg("KXYZ F I04 I - 010 RW22:PG E__F @ 02500 -"),
        ];
        let named = names(&["KXYZ"]);
        let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
        assert_eq!(b.counts.default_fix_unplaced, 0);
        let c = b
            .corridors
            .iter()
            .find(|c| c.kind == CK_APPROACH && c.thr_lat_e7 == e7(40.0))
            .unwrap();
        assert!(near(c.length_m, want, 1.0), "{}", c.length_m);
    }

    /// A reader that hands out at most `step` bytes a call, as a pipe or a slow disk does.
    struct Trickle<'a> {
        bytes: &'a [u8],
        step: usize,
    }

    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.step.min(buf.len()).min(self.bytes.len());
            buf[..n].copy_from_slice(&self.bytes[..n]);
            self.bytes = &self.bytes[n..];
            Ok(n)
        }
    }

    // REQ: OA-MSAW-059
    #[test]
    fn a_cifp_read_in_pieces_gives_the_same_build_as_one_read_whole() {
        let bytes = file(&lines());
        let whole = Held::read(bytes.as_slice(), "test").unwrap();
        for step in [1, 7, 131, 133, 4096] {
            let reader = std::io::BufReader::with_capacity(
                64,
                Trickle {
                    bytes: &bytes,
                    step,
                },
            );
            let held = Held::read(reader, "test").unwrap();
            let named = names(&["KTST", "KAAA"]);
            assert_eq!(
                build(&held, &params(&named, &|_| true)).unwrap(),
                build(&whole, &params(&named, &|_| true)).unwrap(),
                "{step}"
            );
        }
    }

    // REQ: OA-MSAW-059
    #[test]
    fn the_stream_keeps_airports_runways_approaches_and_fixes_and_no_other_procedure() {
        let mut v = lines();
        // A STAR and a SID that names no runway: nothing of them is kept.
        v.push(leg("KTST E TESTR5 5 ALL 010 FAF36 E___ - - -"));
        v.push(leg("KTST D TESTD5 5 ALL 010 FAF36 E___ - - -"));
        let held = parse(&v);
        let base = parse(&lines());
        assert_eq!(held.sid_runways, base.sid_runways);
        assert_eq!(held.approaches, base.approaches);
        assert_eq!(held.fixes.len(), base.fixes.len());
        assert_eq!(held.runways.len(), base.runways.len());
        assert_eq!(held.refused_records, 0);
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_displaced_threshold_shortens_the_run_from_the_landing_threshold() {
        let with = |displaced: &str| {
            let mut v = lines();
            for l in &mut v {
                if l.as_bytes()[12] == b'G' && l.contains("KTSTK5GRW09") {
                    l.replace_range(71..75, displaced);
                }
            }
            let named = names(&["KTST"]);
            let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
            let strip = *b
                .corridors
                .iter()
                .find(|c| c.kind == CK_RUNWAY && near(c.out_bearing_deg, 89.9835, 0.001))
                .unwrap();
            strip.length_m
        };
        // The 5,000 ft of the record less the displacement, from the landing threshold; a
        // displacement past the whole length leaves the one foot the run never goes below.
        assert!(near(with("0000"), 5000.0 * 0.3048 + 1852.0, 1e-9));
        assert!(near(with("0500"), 4500.0 * 0.3048 + 1852.0, 1e-9));
        assert!(near(with("9000"), 1.0 * 0.3048 + 1852.0, 1e-9));
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_runway_a_sid_names_with_no_direction_or_no_elevation_is_counted_in_its_own_phase() {
        let mut v = vec![
            // No elevation of the airport: a runway with none of its own has none.
            airport("KSDX", 'Y', "N40000000", "W090000000", ""),
            // 01: an elevation, no bearing, no opposite end. 05: a bearing, no elevation.
            runway("KSDX 01 05000 - N40000000 W090000000 00100 50 100"),
            runway("KSDX 05 05000 0500 N40100000 W090000000 - 50 100"),
        ];
        for rw in ["RW01", "RW05"] {
            v.push(leg(&format!("KSDX D TST1 4 {rw} 010 - - - - -")));
        }
        let named = names(&["KSDX"]);
        let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
        assert_eq!(b.counts.refused_runway_no_direction, 1);
        assert_eq!(b.counts.refused_runway_no_elevation, 1);
        assert!(b.corridors.is_empty());
    }

    // REQ: OA-MSAW-060
    #[test]
    fn a_fix_is_found_by_its_airport_and_its_whole_name_and_the_first_of_a_name_is_taken() {
        let mut v = Vec::new();
        // Both airports have a fix FAF; KAAA's is 3 minutes of latitude (3.0 NM) north of its
        // threshold, KBBB's 2 minutes. Each has a second FAF further out, and a longer name that
        // begins with it, which are not the one the leg names.
        for (apt, lon, minutes) in [("KAAA", "W090000000", 3), ("KBBB", "W080000000", 2)] {
            v.push(airport(apt, 'Y', "N40000000", lon, "00100"));
            v.push(runway(&format!(
                "{apt} 36 05000 3600 N40000000 {lon} 00100 50 100"
            )));
            v.push(waypoint(apt, "FAF", &format!("N400{minutes}0000"), lon));
            v.push(waypoint(apt, "FAF", "N40040000", lon));
            v.push(waypoint(apt, "FAFAA", "N40010000", lon));
            v.push(waypoint(apt, "FA", "N40010000", lon));
            v.push(leg(&format!("{apt} F I36 I - 010 FAF E__F @ 02500 -")));
        }
        // A fix of another airport's own is not one of this airport's.
        v.push(airport("KCCC", 'Y', "N40000000", "W070000000", "00100"));
        v.push(runway(
            "KCCC 36 05000 3600 N40000000 W070000000 00100 50 100",
        ));
        v.push(leg("KCCC F I36 I - 010 FAF E__F @ 02500 -"));
        let named = names(&["KAAA", "KBBB", "KCCC"]);
        let b = build(&parse(&v), &params(&named, &|_| true)).unwrap();
        let length_at = |lon_e7: i32| {
            b.corridors
                .iter()
                .find(|c| c.kind == CK_APPROACH && c.thr_lon_e7 == lon_e7)
                .unwrap()
                .length_m
        };
        assert!(near(length_at(-900_000_000), 0.05 * M_PER_DEG, 1.0));
        assert!(near(length_at(-800_000_000), 2.0 / 60.0 * M_PER_DEG, 1.0));
        // KCCC's leg names a FAF it has no record of: 5 NM, counted.
        assert!(near(length_at(-700_000_000), 5.0 * NM_M, 1e-9));
        assert_eq!(b.counts.default_fix_unplaced, 1);
    }

    #[test]
    fn a_fix_name_is_padded_to_five_bytes_and_cut_there() {
        let k = FixKey::new(FixKind::Vor, "AB", "CD");
        assert_eq!((&k.first, &k.second), (b"AB   ", b"CD   "));
        let k = FixKey::new(FixKind::Ndb, "ABCDEFG", "");
        assert_eq!((&k.first, &k.second), (b"ABCDE", b"     "));
        assert!(FixKey::new(FixKind::Vor, "AB", "CD") < FixKey::new(FixKind::Vor, "AB", "CE"));
        assert!(
            FixKey::new(FixKind::TerminalWaypoint, "Z", "Z") < FixKey::new(FixKind::Vor, "A", "A")
        );
    }
}
