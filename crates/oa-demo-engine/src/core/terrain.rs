//! Class: core (RULESET B1, B7). The floors the terrain warning of the web demo is given (OA-DEMO-018): the highest
//! ground of a baked grid of the Denver circle (OADT1, `.github/scripts/demo_terrain.py`), the Colorado obstacles of
//! the FAA Digital Obstacle File, and the terminal areas around the airports of the demo's sector. Integer arithmetic
//! only. A floor is never lower than the data: the grid holds the highest ground of each cell in steps of its own
//! size, rounded up, and a point looks at every cell its radius touches.

extern crate alloc;
use super::{DemoEngine, EngineError};
use alloc::vec::Vec;
use oa_msaw::{FloorSample, FLOOR_NONE};

const MAGIC: &[u8; 8] = b"OADT1\0\0\0";
const HEADER_BYTES: usize = 40;
const OBSTACLE_BYTES: usize = 12;
/// Metres to a degree of latitude, rounded down: a radius turns into more degrees than it is, never fewer.
const M_PER_DEG_LAT_LOW: i64 = 110_000;
/// Metres to a degree of longitude at 41 N, rounded down.
const M_PER_DEG_LON_LOW: i64 = 83_000;
/// The terminal area of an airport (`tools/oa-msaw/testdata/dev.cfg`, development values, not FAA values).
pub const AIRPORT_AREA_M: i64 = 9_260;
pub const AIRPORT_AREA_CEILING_FT_AGL: i32 = 3_000;
pub const AIRPORT_AREA_CLEARANCE_FT: i32 = 200;
const E7: i64 = 10_000_000;

/// The grid, the obstacles and the airports' areas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terrain {
    cells_per_degree: i64,
    rows: i64,
    cols: i64,
    step_ft: i32,
    north_e7: i64,
    west_e7: i64,
    grid: Vec<u8>,
    obstacles: Vec<(i32, i32, i32)>,
    airports: Vec<(i32, i32, i32)>,
    highest_ft: i32,
    highest_obstacle_ft: i32,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn i32_at(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

impl Terrain {
    /// Reads an OADT1 asset. `airports` are the airports of the sector as latitude and longitude in 1e-7 degree;
    /// each gets the ground elevation of its own cell.
    pub fn parse(bytes: &[u8], airports: &[(i32, i32)]) -> Result<Self, &'static str> {
        if bytes.get(..8) != Some(&MAGIC[..]) {
            return Err("terrain asset: not OADT1");
        }
        let short = "terrain asset: truncated";
        let per_degree = i64::from(u16_at(bytes, 8).ok_or(short)?);
        let rows = i64::from(u16_at(bytes, 10).ok_or(short)?);
        let cols = i64::from(u16_at(bytes, 12).ok_or(short)?);
        let step_ft = i32::from(u16_at(bytes, 14).ok_or(short)?);
        let north_e7 = i64::from(i32_at(bytes, 16).ok_or(short)?);
        let west_e7 = i64::from(i32_at(bytes, 24).ok_or(short)?);
        let count = usize::try_from(i32_at(bytes, 36).ok_or(short)?).map_err(|_| short)?;
        if per_degree == 0 || rows == 0 || cols == 0 || step_ft == 0 {
            return Err("terrain asset: empty grid");
        }
        let cells = usize::try_from(rows.checked_mul(cols).ok_or(short)?).map_err(|_| short)?;
        let grid_at = count
            .checked_mul(OBSTACLE_BYTES)
            .and_then(|n| n.checked_add(HEADER_BYTES))
            .ok_or(short)?;
        if bytes.len() != grid_at.checked_add(cells).ok_or(short)? {
            return Err("terrain asset: wrong length");
        }
        let mut obstacles = Vec::new();
        obstacles
            .try_reserve_exact(count)
            .map_err(|_| "terrain asset: no room")?;
        let mut highest_obstacle_ft = 0;
        for n in 0..count {
            let at = HEADER_BYTES + n * OBSTACLE_BYTES;
            let top = i32::from(u16_at(bytes, at + 8).ok_or(short)?);
            highest_obstacle_ft = highest_obstacle_ft.max(top);
            obstacles.push((
                i32_at(bytes, at).ok_or(short)?,
                i32_at(bytes, at + 4).ok_or(short)?,
                top,
            ));
        }
        let mut grid = Vec::new();
        grid.try_reserve_exact(cells)
            .map_err(|_| "terrain asset: no room")?;
        grid.extend_from_slice(bytes.get(grid_at..).ok_or(short)?);
        let highest_ft = i32::from(grid.iter().copied().max().unwrap_or(0))
            .checked_mul(step_ft)
            .ok_or(short)?;
        let mut terrain = Self {
            cells_per_degree: per_degree,
            rows,
            cols,
            step_ft,
            north_e7,
            west_e7,
            grid,
            obstacles,
            airports: Vec::new(),
            highest_ft,
            highest_obstacle_ft,
        };
        for &(lat, lon) in airports {
            if let Some(elevation) = terrain.cell_ft(lat, lon) {
                terrain.airports.push((lat, lon, elevation));
            }
        }
        Ok(terrain)
    }

    /// The highest ground of the whole grid, feet.
    pub const fn highest_ft(&self) -> i32 {
        self.highest_ft
    }

    /// The highest obstacle top of the file's slice, feet.
    pub const fn highest_obstacle_ft(&self) -> i32 {
        self.highest_obstacle_ft
    }

    /// The airports given a terminal area: latitude, longitude, ground feet.
    pub fn airports(&self) -> &[(i32, i32, i32)] {
        &self.airports
    }

    /// The obstacles read.
    pub fn obstacle_count(&self) -> usize {
        self.obstacles.len()
    }

    /// The cell holding a point: row from the north edge and column from the west edge, none outside the grid.
    fn cell_of(&self, lat_e7: i64, lon_e7: i64) -> Option<(i64, i64)> {
        let down = self.north_e7.checked_sub(lat_e7)?;
        let across = lon_e7.checked_sub(self.west_e7)?;
        if down < 0 || across < 0 {
            return None;
        }
        let row = down.checked_mul(self.cells_per_degree)? / E7;
        let col = across.checked_mul(self.cells_per_degree)? / E7;
        ((0..self.rows).contains(&row) && (0..self.cols).contains(&col)).then_some((row, col))
    }

    fn steps_at(&self, row: i64, col: i64) -> Option<i32> {
        let at = usize::try_from(row.checked_mul(self.cols)?.checked_add(col)?).ok()?;
        self.grid.get(at).map(|s| i32::from(*s))
    }

    /// The highest ground of the cell holding a point, feet.
    pub fn cell_ft(&self, lat_e7: i32, lon_e7: i32) -> Option<i32> {
        let (row, col) = self.cell_of(i64::from(lat_e7), i64::from(lon_e7))?;
        self.steps_at(row, col)?.checked_mul(self.step_ft)
    }

    /// The floors at a point and its query radius in metres. The ground is the highest of the cells the radius
    /// touches; none of them in the grid is no coverage. The obstacles are every one within the radius; the
    /// terminal area applies when the point is within the airport area of an airport.
    pub fn floor_at(&self, lat_e7: i32, lon_e7: i32, radius_m: f32) -> FloorSample {
        let none = FloorSample {
            terrain_ft: FLOOR_NONE,
            obstacle_ft: FLOOR_NONE,
            obstacle_covered: false,
            mva_ft: FLOOR_NONE,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft: FLOOR_NONE,
            apt_ceiling_ft: FLOOR_NONE,
        };
        // A radius that is not a number or is huge is no coverage: the cycle then lists the point as skipped.
        if !(0.0..=200_000.0).contains(&radius_m) {
            return none;
        }
        let radius = radius_m as i64 + 1;
        let (lat, lon) = (i64::from(lat_e7), i64::from(lon_e7));
        let dlat = radius.saturating_mul(E7) / M_PER_DEG_LAT_LOW + 1;
        let dlon = radius.saturating_mul(E7) / M_PER_DEG_LON_LOW + 1;
        // A point whose radius leaves the grid has no full coverage.
        let (Some((r0, c0)), Some((r1, c1))) = (
            self.cell_of(lat.saturating_add(dlat), lon.saturating_sub(dlon)),
            self.cell_of(lat.saturating_sub(dlat), lon.saturating_add(dlon)),
        ) else {
            return none;
        };
        let mut steps = 0;
        for row in r0..=r1 {
            for col in c0..=c1 {
                steps = steps.max(self.steps_at(row, col).unwrap_or(0));
            }
        }
        let terrain_ft = steps.saturating_mul(self.step_ft);
        let mut obstacle_ft = FLOOR_NONE;
        for &(olat, olon, top) in &self.obstacles {
            if i64::from(olat) >= lat - dlat
                && i64::from(olat) <= lat + dlat
                && i64::from(olon) >= lon - dlon
                && i64::from(olon) <= lon + dlon
            {
                obstacle_ft = obstacle_ft.max(top);
            }
        }
        let (mut apt_clearance_ft, mut apt_ceiling_ft) = (FLOOR_NONE, FLOOR_NONE);
        for &(alat, alon, elevation) in &self.airports {
            let dy = (i64::from(alat) - lat) * M_PER_DEG_LAT_LOW / E7;
            let dx = (i64::from(alon) - lon) * M_PER_DEG_LON_LOW / E7;
            if dy * dy + dx * dx <= AIRPORT_AREA_M * AIRPORT_AREA_M {
                apt_clearance_ft = AIRPORT_AREA_CLEARANCE_FT;
                let ceiling = elevation.saturating_add(AIRPORT_AREA_CEILING_FT_AGL);
                apt_ceiling_ft = if apt_ceiling_ft == FLOOR_NONE {
                    ceiling
                } else {
                    apt_ceiling_ft.min(ceiling)
                };
            }
        }
        FloorSample {
            terrain_ft,
            obstacle_ft,
            obstacle_covered: true,
            mva_ft: FLOOR_NONE,
            gtm_clearance_ft: FLOOR_NONE,
            apt_clearance_ft,
            apt_ceiling_ft,
        }
    }
}

/// The development values of the terrain warning (`tools/oa-msaw/testdata/dev.cfg`, "DEVELOPMENT VALUES, NOT FAA
/// VALUES"), with the capacity of the demo.
pub fn demo_msaw_config(tracks: usize) -> oa_msaw::MsawConfig {
    oa_msaw::MsawConfig {
        max_tracks: tracks,
        max_open: tracks,
        track_budget: tracks,
        look_ahead_s: 60.0,
        warning_s: 20.0,
        samples: 13,
        hysteresis_ns: 10_000_000_000,
        terrain_clearance_ft: 500,
        obstacle_clearance_ft: 500,
        max_speed_mps: 400.0,
        wide_degrade_share: 0.2,
        approach_allowance_ft: 100,
        approach_min_clearance_ft: 100,
        departure_min_clearance_ft: 100,
        velocity_uncertainty_mps: 5.0,
        max_altitude_age_s: 12.0,
        stale_hold_s: 30.0,
        altitude_loss_degrade_share: 0.5,
        terminal_lookahead_s: 15.0,
        capture_heading_deg: 30.0,
        corridors: alloc::boxed::Box::default(),
    }
}

/// Below this pressure altitude no altimeter setting is known in the demo, so the altitude is lowered by
/// [`NO_QNH_ALLOWANCE_FT`] and the track is flagged `F_QNH_MISSING` (the console's rule without a METAR).
pub const TRANSITION_FT: f32 = 18_000.0;
pub const NO_QNH_ALLOWANCE_FT: f32 = 300.0;
/// A track this far above the highest floor of the grid, with the most a descent of the look-ahead can lose, is
/// provably not a violation and is not given to the cycle.
pub const CLEAR_ABOVE_FT: i32 = 12_000;

/// What the terrain warning keeps between scans.
pub struct TerrainWarning {
    pub terrain: Terrain,
    state: oa_msaw::MsawState,
    alerts: oa_msaw::AlertLog,
    skips: oa_msaw::SkipLog,
    floors: Vec<FloorSample>,
    pub rows: Vec<oa_msaw::MsawTrack>,
    pub cycles: u64,
}

impl TerrainWarning {
    /// A warning for at most `tracks` tracks on `terrain`.
    pub fn new(terrain: Terrain, tracks: usize) -> Result<Self, &'static str> {
        let state = oa_msaw::msaw_new(&demo_msaw_config(tracks))?;
        let mut rows = Vec::new();
        rows.try_reserve_exact(tracks).map_err(|_| "no room")?;
        let mut floors = Vec::new();
        floors
            .try_reserve_exact(tracks.saturating_mul(13))
            .map_err(|_| "no room")?;
        Ok(Self {
            terrain,
            state,
            alerts: oa_msaw::alert_log_new(4096)?,
            skips: oa_msaw::skip_log_new(4096)?,
            floors,
            rows,
            cycles: 0,
        })
    }

    /// The altitude as the warning takes it: pressure altitude, lowered below the transition altitude (no
    /// altimeter setting). The flags to add.
    pub fn datum_of(alt_ft: f32) -> (f32, u16) {
        if alt_ft.is_finite() && alt_ft < TRANSITION_FT {
            (alt_ft - NO_QNH_ALLOWANCE_FT, oa_msaw::F_QNH_MISSING)
        } else {
            (alt_ft, 0)
        }
    }

    /// True when a track at this altitude cannot be in violation within the look-ahead.
    pub fn clear_above(&self, alt_ft: f32) -> bool {
        let floor = self
            .terrain
            .highest_ft()
            .max(self.terrain.highest_obstacle_ft());
        alt_ft.is_finite() && alt_ft >= (floor + CLEAR_ABOVE_FT) as f32
    }

    /// One cycle over `self.rows`, filled by the caller. The state of the net goes to `net`.
    pub fn scan(
        &mut self,
        at_ns: i64,
        net: &mut super::StateTable,
        inhibits: &mut super::InhibitTable,
    ) {
        oa_msaw::alert_log_clear(&mut self.alerts);
        oa_msaw::skip_log_clear(&mut self.skips);
        oa_msaw::msaw_plan(&mut self.state, at_ns, &self.rows, &mut self.skips);
        self.floors.clear();
        for p in oa_msaw::msaw_points(&self.state) {
            self.floors
                .push(self.terrain.floor_at(p.lat_e7, p.lon_e7, p.radius_m));
        }
        oa_msaw::msaw_evaluate(
            &mut self.state,
            &self.floors,
            &mut self.alerts,
            &mut self.skips,
            net,
            inhibits,
        );
        self.cycles = self.cycles.saturating_add(1);
    }

    /// The alerts open now.
    pub fn open(&self) -> &[oa_msaw::Alert] {
        oa_msaw::msaw_open(&self.state)
    }
}

/// The flags of a conflict alert row that the terrain warning takes: coasting and uncertain (the same bits in both).
const KEPT_FLAGS: u8 = oa_ca::F_COAST | oa_ca::F_UNCERTAIN;

/// The track of the conflict alert's row as the terrain warning takes it, with the altitude as the warning takes it
/// (see [`TerrainWarning::datum_of`]); none when no descent of the look-ahead can bring it to a floor.
pub(super) fn msaw_track_of(
    row: &oa_ca::CaTrack,
    warning: &TerrainWarning,
) -> Option<oa_msaw::MsawTrack> {
    if warning.clear_above(row.alt_ft) {
        return None;
    }
    let (alt_ft, qnh) = TerrainWarning::datum_of(row.alt_ft);
    Some(oa_msaw::MsawTrack {
        lat_deg: row.lat_deg,
        lon_deg: row.lon_deg,
        addr: row.addr,
        vel_east_mps: row.vel_east_mps,
        vel_north_mps: row.vel_north_mps,
        r95_m: row.r95_m,
        alt_ft,
        vrate_fpm: row.vrate_fpm,
        // The two sets of bits are apart, so the sum is the union.
        flags: qnh + u16::from(row.flags & KEPT_FLAGS),
        ground: oa_msaw::GROUND_UNKNOWN,
        alt_age_s: f32::NAN,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    })
}

impl DemoEngine {
    /// Gives the terrain warning the tracks of this scan (the rows the conflict alert was just given) and runs its
    /// cycle. Nothing runs when the build carries no terrain.
    pub(super) fn run_terrain_scan(&mut self, at_ns: i64) {
        let Some(mut warning) = self.terrain.take() else {
            return;
        };
        warning.rows.clear();
        for row in &self.ca_rows {
            if let Some(track) = msaw_track_of(row, &warning) {
                warning.rows.push(track);
            }
        }
        warning.scan(at_ns, &mut self.safety_states, &mut self.safety_inhibits);
        self.terrain = Some(warning);
    }

    /// Starts the terrain warning on a baked grid (OADT1). The airports are those of the sector.
    pub fn enable_terrain(
        &mut self,
        bytes: &[u8],
        airports: &[(i32, i32)],
    ) -> Result<(), EngineError> {
        let terrain = Terrain::parse(bytes, airports).map_err(EngineError::Scenario)?;
        self.terrain = Some(TerrainWarning::new(terrain, self.cap).map_err(EngineError::Config)?);
        Ok(())
    }
}

/// The alert marks of the block of each aircraft, one for each address in increasing order: the address, whether a
/// conflict alert holds it and whether a terrain warning does.
pub(super) fn merge_marks(mut marks: Vec<(u32, bool, bool)>) -> Vec<(u32, bool, bool)> {
    marks.sort_unstable();
    let mut merged: Vec<(u32, bool, bool)> = Vec::new();
    for (address, conflict, terrain) in marks {
        match merged.last_mut() {
            Some(last) if last.0 == address => {
                last.1 |= conflict;
                last.2 |= terrain;
            }
            _ => merged.push((address, conflict, terrain)),
        }
    }
    merged
}

/// What the terrain warning is, on the status row. Says where its numbers come from and what its altitudes are. Not more
/// than 110 letters: the row ends before the alert list at the right of the scope (a frame test holds it).
pub const TERRAIN_ON: &str = "TERRAIN WARNING ON - NO QNH, PRESS ALT - 500 FT CLR";

impl DemoEngine {
    /// The status row of the terrain warning: what it is while it runs, why it is not when the build carries no
    /// terrain, and that its net is down when the net says so.
    pub(super) fn terrain_status_line(&self) -> alloc::string::String {
        use alloc::string::String;
        let Some(warning) = &self.terrain else {
            return String::from(super::TERRAIN_OFF);
        };
        let mut line = String::from(TERRAIN_ON);
        let net = oa_safety::net::net_status(
            &self.safety_states,
            &self.safety_inhibits,
            oa_safety::net::NetId::Msaw,
            self.current_ns,
        );
        if warning.cycles > 0
            && !matches!(
                net.state,
                oa_safety::net::NetState::Running | oa_safety::net::NetState::Degraded { .. }
            )
        {
            line.push_str(" - NET UNAVAILABLE");
        }
        line
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const NORTH: i32 = 400_000_000;
    const WEST: i32 = -1_050_000_000;
    /// One cell, 1/240 degree, in 1e-7 degree (rounded down).
    const CELL: i32 = 41_666;

    /// A grid of 4 rows and 4 columns, north-west first, steps of 64 ft.
    fn asset(cells: &[u8; 16], obstacles: &[(i32, i32, u16)]) -> Vec<u8> {
        sized(4, 4, cells, obstacles)
    }

    /// A grid of `rows` by `cols` cells, the given cells repeated to fill it.
    fn sized(rows: u16, cols: u16, cells: &[u8], obstacles: &[(i32, i32, u16)]) -> Vec<u8> {
        let mut b = Vec::from(&b"OADT1\0\0\0"[..]);
        for v in [240_u16, rows, cols, 64] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in [
            NORTH,
            NORTH - i32::from(rows) * CELL,
            WEST,
            WEST + i32::from(cols) * CELL,
        ] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&0_u32.to_le_bytes());
        b.extend_from_slice(&(obstacles.len() as u32).to_le_bytes());
        for &(lat, lon, top) in obstacles {
            b.extend_from_slice(&lat.to_le_bytes());
            b.extend_from_slice(&lon.to_le_bytes());
            b.extend_from_slice(&top.to_le_bytes());
            b.extend_from_slice(&0_u16.to_le_bytes());
        }
        for n in 0..usize::from(rows) * usize::from(cols) {
            b.push(cells[n % cells.len()]);
        }
        b
    }

    /// The middle of a cell.
    fn centre(row: i32, col: i32) -> (i32, i32) {
        (NORTH - row * CELL - CELL / 2, WEST + col * CELL + CELL / 2)
    }

    fn flat(step: u8) -> [u8; 16] {
        [step; 16]
    }

    // REQ: OA-DEMO-018
    #[test]
    fn a_cell_is_its_steps_times_the_step_and_outside_the_grid_is_nothing() {
        let mut cells = flat(10);
        cells[6] = 100;
        let t = Terrain::parse(&asset(&cells, &[]), &[]).unwrap();
        let (lat, lon) = centre(1, 2);
        assert_eq!(t.cell_ft(lat, lon), Some(6_400));
        let (lat, lon) = centre(0, 0);
        assert_eq!(t.cell_ft(lat, lon), Some(640));
        assert_eq!(t.highest_ft(), 6_400);
        // The north and west edges belong to the grid, a unit beyond them does not.
        assert_eq!(t.cell_ft(NORTH, WEST), Some(640));
        assert_eq!(t.cell_ft(NORTH + 1, lon), None);
        assert_eq!(t.cell_ft(lat, WEST - 1), None);
        assert_eq!(t.cell_ft(NORTH - 4 * CELL - 1_000, lon), None);
        assert_eq!(t.cell_ft(lat, WEST + 4 * CELL + 1_000), None);
    }

    // REQ: OA-DEMO-018
    #[test]
    fn a_wrong_asset_is_refused_by_name() {
        let good = asset(&flat(1), &[]);
        assert!(Terrain::parse(&good, &[]).is_ok());
        let mut magic = good.clone();
        magic[0] = b'X';
        assert_eq!(Terrain::parse(&magic, &[]), Err("terrain asset: not OADT1"));
        assert_eq!(
            Terrain::parse(&good[..30], &[]),
            Err("terrain asset: truncated")
        );
        assert_eq!(
            Terrain::parse(&good[..good.len() - 1], &[]),
            Err("terrain asset: wrong length")
        );
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(
            Terrain::parse(&longer, &[]),
            Err("terrain asset: wrong length")
        );
        // A zero in any of the four sizes is an empty grid, whichever it is.
        for at in [8, 10, 12, 14] {
            let mut empty = good.clone();
            empty[at] = 0;
            empty[at + 1] = 0;
            assert_eq!(
                Terrain::parse(&empty, &[]),
                Err("terrain asset: empty grid"),
                "{at}"
            );
        }
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_floor_is_the_highest_cell_the_radius_touches() {
        let mut cells = [10_u8; 100];
        cells[4 * 10 + 4] = 90; // row 4, column 4
        let t = Terrain::parse(&sized(10, 10, &cells, &[]), &[]).unwrap();
        let (lat, lon) = centre(5, 5);
        // A small radius stays in its own cell.
        assert_eq!(t.floor_at(lat, lon, 10.0).terrain_ft, 640);
        // A radius of 600 m reaches the next cell north-west (a cell is about 460 m by 350 m).
        let wide = t.floor_at(lat, lon, 600.0);
        assert_eq!(wide.terrain_ft, 5_760);
        assert!(wide.obstacle_covered);
        assert_eq!(wide.obstacle_ft, FLOOR_NONE);
        assert_eq!(wide.mva_ft, FLOOR_NONE);
        assert_eq!(wide.gtm_clearance_ft, FLOOR_NONE);
        assert_eq!(wide.apt_clearance_ft, FLOOR_NONE);
        assert_eq!(wide.apt_ceiling_ft, FLOOR_NONE);
    }

    // REQ: OA-DEMO-018
    #[test]
    fn a_point_whose_radius_leaves_the_grid_or_is_not_a_number_has_no_coverage() {
        let t = Terrain::parse(&asset(&flat(10), &[]), &[]).unwrap();
        let (lat, lon) = centre(0, 0);
        for radius in [1_000.0, f32::NAN, -1.0, 250_000.0] {
            let floor = t.floor_at(lat, lon, radius);
            assert_eq!(floor.terrain_ft, FLOOR_NONE);
            assert!(!floor.obstacle_covered);
        }
        let (lat, lon) = centre(2, 2);
        assert_eq!(t.floor_at(lat, lon, 0.0).terrain_ft, 640);
        assert_eq!(t.floor_at(lat, lon, 200_000.0).terrain_ft, FLOOR_NONE);
    }

    // REQ: OA-DEMO-018
    #[test]
    fn an_obstacle_counts_when_it_is_inside_the_radius_and_the_tallest_wins() {
        let (lat, lon) = centre(20, 20);
        let obstacles = [
            (lat + 100, lon, 9_000),
            (lat, lon + 100, 9_500),
            (lat + 40_000, lon, 12_000),
            (lat, lon - 40_000, 12_000),
        ];
        let t = Terrain::parse(&sized(40, 40, &[10], &obstacles), &[]).unwrap();
        assert_eq!(t.obstacle_count(), 4);
        assert_eq!(t.highest_obstacle_ft(), 12_000);
        assert_eq!(t.floor_at(lat, lon, 100.0).obstacle_ft, 9_500);
        assert_eq!(t.floor_at(lat, lon, 1.0).obstacle_ft, 9_500);
        // A radius is metres, 110 km to a degree north and 83 km east: 40,000 e-7 degree is 440 m north.
        assert_eq!(t.floor_at(lat + 80_000, lon, 1.0).obstacle_ft, FLOOR_NONE);
        assert_eq!(t.floor_at(lat, lon, 600.0).obstacle_ft, 12_000);
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_box_of_a_radius_is_its_metres_in_degrees_rounded_up_to_the_unit() {
        // 100 m asked for is 101 m, which is 9,181 e-7 degree of latitude and 12,168 of longitude, and one more of each.
        let (lat, lon) = centre(20, 20);
        for (dlat, dlon, seen) in [
            (9_182, 0, true),
            (9_183, 0, false),
            (-9_182, 0, true),
            (-9_183, 0, false),
            (0, 12_169, true),
            (0, 12_170, false),
            (0, -12_169, true),
            (0, -12_170, false),
        ] {
            let t = Terrain::parse(
                &sized(40, 40, &[10], &[(lat + dlat, lon + dlon, 9_000)]),
                &[],
            )
            .unwrap();
            let want = if seen { 9_000 } else { FLOOR_NONE };
            assert_eq!(
                t.floor_at(lat, lon, 100.0).obstacle_ft,
                want,
                "{dlat} {dlon}"
            );
        }
    }

    // REQ: OA-DEMO-018
    #[test]
    fn an_airport_gives_its_terminal_area_with_the_lowest_ceiling() {
        let (lat, lon) = centre(2, 2);
        let mut cells = flat(10);
        cells[10] = 20; // the airport's own cell, 1,280 ft
        cells[9] = 10; // the next airport's cell, 640 ft
        let (lat2, lon2) = centre(2, 1);
        let t = Terrain::parse(
            &asset(&cells, &[]),
            &[(lat, lon), (lat2, lon2), (NORTH + 1_000_000, lon)],
        )
        .unwrap();
        // The airport outside the grid has no elevation and no area.
        assert_eq!(t.airports(), &[(lat, lon, 1_280), (lat2, lon2, 640)]);
        let at = t.floor_at(lat, lon, 10.0);
        assert_eq!(at.apt_clearance_ft, AIRPORT_AREA_CLEARANCE_FT);
        // Both areas hold the point, and the lowest ceiling is the one that applies.
        assert_eq!(at.apt_ceiling_ft, 640 + AIRPORT_AREA_CEILING_FT_AGL);
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_terminal_area_ends_at_its_radius() {
        // 100 by 100 cells, 44 km by 35 km, with the airport in the middle.
        let (lat, lon) = centre(50, 50);
        let t = Terrain::parse(&sized(100, 100, &[10], &[]), &[(lat, lon)]).unwrap();
        let north = |m: i32| lat + m * 1_000 / 11;
        assert_eq!(t.floor_at(north(9_000), lon, 0.0).apt_clearance_ft, 200);
        assert_eq!(
            t.floor_at(north(9_500), lon, 0.0).apt_clearance_ft,
            FLOOR_NONE
        );
        assert_eq!(
            t.floor_at(north(9_500), lon, 0.0).apt_ceiling_ft,
            FLOOR_NONE
        );
        let east = |m: i32| lon + m * 120;
        assert_eq!(t.floor_at(lat, east(9_000), 0.0).apt_clearance_ft, 200);
        assert_eq!(
            t.floor_at(lat, east(9_500), 0.0).apt_clearance_ft,
            FLOOR_NONE
        );
    }

    /// A warning on a small grid whose highest ground is 6,400 ft and whose tallest obstacle is 12,000 ft.
    fn small_warning() -> TerrainWarning {
        let (lat, lon) = centre(1, 1);
        let mut cells = flat(10);
        cells[6] = 100;
        let terrain = Terrain::parse(&asset(&cells, &[(lat, lon, 12_000)]), &[]).unwrap();
        TerrainWarning::new(terrain, 4).unwrap()
    }

    // REQ: OA-DEMO-018
    #[test]
    fn a_track_is_not_given_to_the_cycle_only_when_it_is_12000_ft_above_the_highest_floor() {
        let w = small_warning();
        // The highest floor of the grid is the obstacle, 12,000 ft.
        assert!(!w.clear_above(23_999.0));
        assert!(w.clear_above(24_000.0));
        assert!(w.clear_above(60_000.0));
        assert!(!w.clear_above(0.0));
        // A track with no altitude is not cleared: the cycle lists it as skipped.
        assert!(!w.clear_above(f32::NAN));
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_conflict_alerts_row_becomes_the_warnings_track_with_the_altitude_lowered_and_the_flags_kept(
    ) {
        assert_eq!(oa_ca::F_COAST, oa_msaw::F_COAST as u8);
        assert_eq!(oa_ca::F_UNCERTAIN, oa_msaw::F_UNCERTAIN as u8);
        let w = small_warning();
        let row = |alt_ft: f32, flags: u8| oa_ca::CaTrack {
            lat_deg: 39.5,
            lon_deg: -104.75,
            addr: 0x10018,
            vel_east_mps: 120.0,
            vel_north_mps: -30.0,
            r95_m: 450.0,
            alt_ft,
            vrate_fpm: -1_500.0,
            flags,
            ground: oa_ca::AIRBORNE,
            alt_age_ds: oa_ca::ALT_AGE_UNKNOWN_DS,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
            tracker_rate_q4: 0,
            tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
        };
        let all = oa_ca::F_COAST | oa_ca::F_UNCERTAIN | oa_ca::F_RADAR_ONLY;
        let low = msaw_track_of(&row(9_000.0, all), &w).unwrap();
        assert_eq!(low.alt_ft, 8_700.0);
        assert_eq!(
            low.flags,
            oa_msaw::F_QNH_MISSING | oa_msaw::F_COAST | oa_msaw::F_UNCERTAIN
        );
        assert_eq!(
            (
                low.lat_deg,
                low.lon_deg,
                low.addr,
                low.vel_east_mps,
                low.vel_north_mps
            ),
            (39.5, -104.75, 0x10018, 120.0, -30.0)
        );
        assert_eq!((low.r95_m, low.vrate_fpm), (450.0, -1_500.0));
        assert_eq!(low.ground, oa_msaw::GROUND_UNKNOWN);
        assert!(low.alt_age_s.is_nan() && low.alt_change_10s_ft.is_nan() && low.ground_ft.is_nan());
        let flag = |flags: u8| msaw_track_of(&row(9_000.0, flags), &w).unwrap().flags;
        assert_eq!(
            flag(oa_ca::F_COAST),
            oa_msaw::F_QNH_MISSING | oa_msaw::F_COAST
        );
        assert_eq!(
            flag(oa_ca::F_UNCERTAIN),
            oa_msaw::F_QNH_MISSING | oa_msaw::F_UNCERTAIN
        );
        assert_eq!(flag(0), oa_msaw::F_QNH_MISSING);
        // At FL180 and above the altitude is as it is and nothing is flagged.
        let high = msaw_track_of(&row(18_000.0, oa_ca::F_COAST), &w).unwrap();
        assert_eq!((high.alt_ft, high.flags), (18_000.0, oa_msaw::F_COAST));
        // Far above everything, the track is left out.
        assert!(msaw_track_of(&row(30_000.0, 0), &w).is_none());
        // No altitude: the warning is given the track to list it as skipped.
        let none = msaw_track_of(&row(f32::NAN, 0), &w).unwrap();
        assert!(none.alt_ft.is_nan());
    }

    // REQ: OA-DEMO-018
    #[test]
    fn below_the_transition_altitude_the_altitude_is_lowered_and_flagged() {
        assert_eq!(
            TerrainWarning::datum_of(17_999.0),
            (17_699.0, oa_msaw::F_QNH_MISSING)
        );
        assert_eq!(TerrainWarning::datum_of(18_000.0), (18_000.0, 0));
        assert_eq!(
            TerrainWarning::datum_of(0.0),
            (-300.0, oa_msaw::F_QNH_MISSING)
        );
        assert!(TerrainWarning::datum_of(f32::NAN).0.is_nan());
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_marks_of_one_aircraft_are_one_and_carry_both_alerts() {
        assert_eq!(
            merge_marks(vec![
                (9, false, true),
                (5, true, false),
                (9, true, false),
                (7, false, true),
                (5, true, false),
            ]),
            vec![(5, true, false), (7, false, true), (9, true, true)]
        );
        assert!(merge_marks(Vec::new()).is_empty());
    }

    /// Runs a check on a large stack: the engine is large, and a debug build keeps several copies of it.
    fn on_big_stack(check: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(check)
            .unwrap()
            .join()
            .unwrap();
    }

    /// A demo engine on the pinned assets with the terrain warning on, run to `second`.
    fn engine_at(second: u64, with_terrain: bool) -> DemoEngine {
        use crate::shell::cut::from_demo_assets_at;
        use crate::shell::sector::parse_demo_sector;
        let read = |name: &str| std::fs::read(format!("../../validation/demo-cut/{name}")).unwrap();
        let unhex = |text: &str| {
            let mut want = [0_u8; 32];
            for (n, b) in want.iter_mut().enumerate() {
                *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
            }
            want
        };
        let (cut, sector, terrain) = (
            read("denver-evaluation-sector-1.oadc"),
            read("denver-sector-1.oads"),
            read("denver-terrain-1.oadt"),
        );
        let cut_sha = unhex("5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209");
        let sector_sha = unhex("ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf");
        let (mut engine, _) = from_demo_assets_at(
            &cut,
            cut_sha,
            &sector,
            sector_sha,
            crate::core::SectorPosition::LowNw,
        )
        .unwrap();
        if with_terrain {
            let parsed = parse_demo_sector(&sector, sector_sha, cut_sha).unwrap();
            engine.enable_terrain(&terrain, &parsed.airports()).unwrap();
        }
        for s in 1..=second {
            engine.advance_to(s * 1_000).unwrap();
        }
        engine
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_status_row_says_what_runs_and_the_briefing_says_the_same() {
        on_big_stack(status_and_briefing);
    }

    fn status_and_briefing() {
        let off = engine_at(5, false);
        assert_eq!(off.terrain_status_line(), crate::core::TERRAIN_OFF);
        let mut on = engine_at(5, true);
        assert_eq!(on.terrain_status_line(), TERRAIN_ON);
        assert_eq!(on.terrain.as_ref().unwrap().cycles, on.counters.ca_cycles);
        assert!(on.counters.ca_cycles >= 4);
        // The ten airports of the sector asset, Denver International among them (39.8617 N, 104.6731 W).
        let airports = on.terrain.as_ref().unwrap().terrain.airports();
        assert_eq!(airports.len(), 10);
        assert!(
            airports.iter().any(|&(lat, lon, elevation)| {
                (lat - 398_617_000).abs() < 100_000
                    && (lon + 1_046_731_000).abs() < 100_000
                    && (5_300..=5_600).contains(&elevation)
            }),
            "{airports:?}"
        );
        let facts = on
            .relief_facts(1, crate::core::desk::controller("BRAVO"))
            .unwrap();
        assert!(facts.terrain_running);
        assert_eq!(facts.terrain_open, Some(0));
        assert!(!facts
            .not_shown
            .iter()
            .any(|t| t == crate::core::TERRAIN_OFF));
        assert_eq!(facts.not_shown.len(), 3);
        let mut off = engine_at(5, false);
        let facts = off
            .relief_facts(1, crate::core::desk::controller("BRAVO"))
            .unwrap();
        assert!(!facts.terrain_running);
        assert_eq!(facts.terrain_open, None);
        assert!(facts
            .not_shown
            .iter()
            .any(|t| t == crate::core::TERRAIN_OFF));
        assert_eq!(facts.not_shown.len(), 4);
    }

    // REQ: OA-DEMO-018
    #[test]
    fn the_status_row_says_the_net_is_unavailable_only_after_its_cycles_and_when_it_is_down() {
        on_big_stack(net_status_row);
    }

    fn net_status_row() {
        // Before the first scan the net has not reported, and that is a start.
        let mut engine = engine_at(0, true);
        engine.current_ns += 3_600_000_000_000;
        assert_eq!(engine.terrain.as_ref().unwrap().cycles, 0);
        assert_eq!(engine.terrain_status_line(), TERRAIN_ON);
        // While it reports the row says what runs, and an hour without a report says the net is down.
        let mut engine = engine_at(5, true);
        assert!(engine.terrain.as_ref().unwrap().cycles > 0);
        assert_eq!(engine.terrain_status_line(), TERRAIN_ON);
        engine.current_ns += 3_600_000_000_000;
        assert_eq!(
            engine.terrain_status_line(),
            alloc::format!("{TERRAIN_ON} - NET UNAVAILABLE")
        );
    }

    // REQ: OA-DEMO-018
    #[test]
    fn a_descending_arrival_in_the_hour_raises_a_caution_that_the_block_carries() {
        on_big_stack(caution_in_the_hour);
    }

    fn caution_in_the_hour() {
        use oa_display::core::traffic::AlertState;
        let engine = engine_at(3_080, true);
        let warning = engine.terrain.as_ref().unwrap();
        let alert = warning
            .open()
            .iter()
            .find(|a| a.addr == 0x10018)
            .expect("the arrival that was seen to descend toward the foothills");
        assert_eq!(alert.peak, oa_msaw::Grade::Caution);
        assert_eq!(alert.worst_kind, oa_msaw::FloorKind::Terrain);
        assert!(alert.worst_margin_ft < 0.0);
        let marks = engine.ca_block_marks();
        let held: Vec<_> = marks
            .iter()
            .filter(|m| m.terrain == AlertState::Unacknowledged)
            .collect();
        assert_eq!(held.len(), warning.open().len());
    }
}
