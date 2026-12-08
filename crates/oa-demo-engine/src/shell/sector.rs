//! Class: shell (RULESET B1, B7). Reads the web demo's sector asset (OADS1, written by
//! `.github/scripts/demo_sector.py`) after its SHA-256 matches the pinned one: our own sector inside Denver
//! Center, drawn from NASR fixes and airways, and the synthetic flight plans of the cut's aircraft
//! (OA-DEMO-012). The airspace data is a US government work; the sector and every plan are ours.

use crate::core::{EngineError, FlightPlan, MapData, SectorPosition};
use crate::shell::cut::Reader;
use std::string::{String, ToString};
use std::vec::Vec;

const MAX_SECTOR_BYTES: usize = 256 * 1024;
const MAGIC: &[u8; 8] = b"OADS1\0\0\0";
/// Fix kinds of the asset: a waypoint, a navaid and an airport.
const KIND_AIRPORT: u8 = 2;

/// The sector asset after its hash and structure are checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoSector {
    pub effective: String,
    pub name: String,
    /// The line the screen carries: whose the sector is.
    pub label: String,
    pub artcc: String,
    pub floor_ft: u32,
    pub ceiling_ft: u32,
    /// The corners of our own sector, each a real NASR fix: latitude and longitude in 1e-7 degree, and its name.
    pub corners: Vec<(i32, i32, String)>,
    /// A fix, navaid or airport: latitude, longitude, name, kind (0 waypoint, 1 navaid, 2 airport).
    pub fixes: Vec<(i32, i32, String, u8)>,
    pub airways: Vec<(String, Vec<(i32, i32)>)>,
    /// A neighbour position for handoffs: name, latitude, longitude, note.
    pub neighbours: Vec<(String, i32, i32, String)>,
    pub plans: Vec<FlightPlan>,
}

fn name8(r: &mut Reader<'_>) -> Result<String, EngineError> {
    let raw = r.array::<8>()?;
    text_of(&raw)
}

fn text_of(raw: &[u8]) -> Result<String, EngineError> {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    let text = core::str::from_utf8(raw.get(..end).unwrap_or_default())
        .map_err(|_| EngineError::Scenario("sector text is not ASCII"))?;
    if !text.is_ascii() {
        return Err(EngineError::Scenario("sector text is not ASCII"));
    }
    Ok(text.to_string())
}

fn string(r: &mut Reader<'_>) -> Result<String, EngineError> {
    let len = usize::from(r.u16()?);
    text_of(r.take(len)?)
}

/// Validates the sector asset against its pinned hash and against the cut it was made for.
pub fn parse_demo_sector(
    bytes: &[u8],
    expected_sha256: [u8; 32],
    cut_sha256: [u8; 32],
) -> Result<DemoSector, EngineError> {
    if bytes.is_empty() || bytes.len() > MAX_SECTOR_BYTES {
        return Err(EngineError::Scenario("sector is empty or exceeds 256 KiB"));
    }
    if oa_sha256::core::sha256::sha256(bytes) != expected_sha256 {
        return Err(EngineError::Scenario("sector SHA-256 mismatch"));
    }
    let mut r = Reader { bytes, at: 0 };
    if &r.array::<8>()? != MAGIC {
        return Err(EngineError::Scenario("sector is not OADS1"));
    }
    if r.array::<32>()? != cut_sha256 {
        return Err(EngineError::Scenario("sector is not made for this cut"));
    }
    let _nasr = r.array::<32>()?;
    let effective = string(&mut r)?;
    let name = string(&mut r)?;
    let label = string(&mut r)?;
    let artcc = string(&mut r)?;
    let floor_ft = r.u32()?;
    let ceiling_ft = r.u32()?;
    if label.is_empty() || floor_ft >= ceiling_ft {
        return Err(EngineError::Scenario("sector label or limits are missing"));
    }
    let mut corners = Vec::new();
    for _ in 0..r.u8()? {
        let lat = r.i32()?;
        let lon = r.i32()?;
        corners.push((lat, lon, name8(&mut r)?));
    }
    if corners.len() < 3 {
        return Err(EngineError::Scenario("sector has fewer than three corners"));
    }
    let mut fixes = Vec::new();
    for _ in 0..r.u16()? {
        let lat = r.i32()?;
        let lon = r.i32()?;
        let fix = name8(&mut r)?;
        fixes.push((lat, lon, fix, r.u8()?));
    }
    let mut airways = Vec::new();
    for _ in 0..r.u16()? {
        let id = name8(&mut r)?;
        let mut line = Vec::new();
        for _ in 0..r.u16()? {
            let lat = r.i32()?;
            line.push((lat, r.i32()?));
        }
        airways.push((id, line));
    }
    let mut neighbours = Vec::new();
    for _ in 0..r.u8()? {
        let who = name8(&mut r)?;
        let lat = r.i32()?;
        let lon = r.i32()?;
        neighbours.push((who, lat, lon, string(&mut r)?));
    }
    let mut plans: Vec<FlightPlan> = Vec::new();
    for _ in 0..r.u16()? {
        let address = r.u32()?;
        let mark = r.u8()?;
        let ends = r.u8()?;
        let fits = r.u8()?;
        let _reserved = r.u8()?;
        let dep = text_of(&r.array::<4>()?)?;
        let arr = text_of(&r.array::<4>()?)?;
        let aircraft_type = text_of(&r.array::<4>()?)?;
        let filed_fl = r.u16()?;
        let code = string(&mut r)?;
        let route = string(&mut r)?;
        if mark > 2 || plans.last().is_some_and(|p| p.address >= address) {
            return Err(EngineError::Scenario("sector plans are out of order"));
        }
        plans.push(FlightPlan {
            address,
            mark,
            ends,
            fits,
            dep,
            arr,
            aircraft_type,
            filed_fl,
            code,
            route,
        });
    }
    if r.at != bytes.len() {
        return Err(EngineError::Scenario(
            "sector has bytes left over after its plans",
        ));
    }
    Ok(DemoSector {
        effective,
        name,
        label,
        artcc,
        floor_ft,
        ceiling_ft,
        corners,
        fixes,
        airways,
        neighbours,
        plans,
    })
}

/// The corners the dividing line of the two halves runs between: two of the ring's own corner fixes.
const DIVIDE: (usize, usize) = (1, 7);
/// How far, in 1e-7 degree, a point may be from a ring edge and still be on it: about 30 m.
const ON_RING: i64 = 3_000;

/// Whether a point is on an edge of the closed ring, within [`ON_RING`].
fn on_ring(ring: &[(i32, i32)], lat: i32, lon: i32) -> bool {
    ring.windows(2).any(|pair| {
        let [(la1, lo1), (la2, lo2)] = *pair else {
            return false;
        };
        let (dy, dx) = (
            i64::from(la2) - i64::from(la1),
            i64::from(lo2) - i64::from(lo1),
        );
        let (py, px) = (
            i64::from(lat) - i64::from(la1),
            i64::from(lon) - i64::from(lo1),
        );
        let within = |a: i32, b: i32, p: i32| {
            i64::from(p) >= i64::from(a.min(b)) - ON_RING
                && i64::from(p) <= i64::from(a.max(b)) + ON_RING
        };
        let cross = i128::from(dx) * i128::from(py) - i128::from(dy) * i128::from(px);
        let len2 = i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy);
        within(la1, la2, lat)
            && within(lo1, lo2, lon)
            && cross * cross <= len2 * i128::from(ON_RING) * i128::from(ON_RING)
    })
}

impl DemoSector {
    /// The airports of the sector asset: latitude and longitude in 1e-7 degree.
    pub fn airports(&self) -> Vec<(i32, i32)> {
        self.fixes
            .iter()
            .filter(|(_, _, _, kind)| *kind == KIND_AIRPORT)
            .map(|(lat, lon, _, _)| (*lat, *lon))
            .collect()
    }

    /// The corners of a position's ring: the whole ring is split by the line between corners [`DIVIDE`], so each half
    /// is made of real corner fixes only. A sector with too few corners keeps the whole ring.
    pub fn ring_of(&self, position: SectorPosition) -> Vec<(i32, i32)> {
        let all: Vec<(i32, i32)> = self.corners.iter().map(|&(la, lo, _)| (la, lo)).collect();
        let (a, b) = DIVIDE;
        if all.len() <= b {
            return all;
        }
        let part = |range: core::ops::Range<usize>| all.get(range).unwrap_or(&[]).iter().copied();
        if position.north_west() {
            part(b..all.len()).chain(part(0..a + 1)).collect()
        } else {
            part(a..b + 1).collect()
        }
    }

    /// The scope's map: the Colorado state line, our own sector's ring, the airways with their names, the fixes and
    /// airports, the handoff boundary points of the neighbours, and the one line that says whose sector this is.
    pub fn map(&self, position: SectorPosition) -> MapData {
        // The Colorado state line is not drawn: it is no boundary of the sector or the Center, and the Center's own
        // boundary is what the label names.
        let mut map = MapData::default();
        let ring = self.ring_of(position);
        if let Some(&first) = ring.first() {
            map.sector = ring
                .iter()
                .copied()
                .chain(core::iter::once(first))
                .collect();
        }
        for (id, line) in &self.airways {
            map.airways.push(line.clone());
            if let Some(&(lat, lon)) = line.get(line.len() / 2) {
                map.notes.push((lat, lon, id.clone()));
            }
        }
        for (lat, lon, name, kind) in &self.fixes {
            if *kind == KIND_AIRPORT {
                map.points.push((*lat, *lon, name.clone()));
            } else {
                map.fixes.push((*lat, *lon, name.clone()));
            }
        }
        // The other half, dim: the handoff boundary points of the neighbours are on the whole ring, and a handoff to
        // either is the same entry from any position.
        let rest = self.ring_of(position.other_half());
        // The other half is named once, quietly, at the middle of its outer corners: the two on the dividing line are
        // left out, and the label sits where the traffic is thinner than at the centre (the map-name placement drops
        // a name that collides with a target or a block).
        let outer = rest.get(1..rest.len().saturating_sub(1)).unwrap_or(&[]);
        if !outer.is_empty() {
            let n = outer.len() as i64;
            let mean = |pick: fn(&(i32, i32)) -> i32| {
                (outer.iter().map(|p| i64::from(pick(p))).sum::<i64>() / n) as i32
            };
            let mut name = String::from(position.other_half().name());
            name.push_str(" - NEIGHBOUR");
            map.neighbour = Some((mean(|p| p.0), mean(|p| p.1), name));
        }
        map.other = rest;
        for (name, lat, lon, _note) in &self.neighbours {
            let ours = on_ring(&map.sector, *lat, *lon);
            map.boundary.push((*lat, *lon, name.clone(), ours));
        }
        let mut label = self.label.clone();
        label.push_str("  POSITION ");
        label.push_str(position.name());
        label.push(' ');
        label.push_str(position.band_text());
        label.push_str("  INSIDE ");
        label.push_str(&self.artcc);
        map.label = Some(label);
        map
    }
}
