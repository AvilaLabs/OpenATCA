//! The areas where several aircraft fail the ADS-B position check, or lose position integrity,
//! close together in space and time (OA-REG-107). Shell (B1, B3, B7).
//!
//! GPS interference shows as many aircraft near one place reporting positions that radar does not
//! confirm, or reporting their integrity gone, in the same minutes. This keeps a fixed grid of
//! cells, and in each cell, for each [`AreaKind`], the last [`MEMBERS`] aircraft with an event inside
//! the window. A cell with at least [`MIN_AIRCRAFT`] distinct aircraft in the window is an area; it
//! stays one until [`QUIET_NS`] has passed with no event in the cell.
//!
//! Every value below is ours: no FAA or standards document gives a number for it (see each
//! constant). Nothing allocates after [`Interference::new`]: the cells and the area list are
//! reserved there, and what does not fit is counted.

mod bytes;

use std::cmp::Ordering;

/// Cell size, 1e-7 degree: 0.5 degree of latitude and of longitude, about 30 NM north-south and
/// 19 to 30 NM east-west across the contiguous US. Ours: wide enough that the jammed aircraft of
/// one terminal area (tens of NM across) fall in one or two cells, narrow enough to say where.
/// A source that spans a cell edge is split between two cells and may show neither (a limit).
pub const CELL_E7: i32 = 5_000_000;
/// Distinct aircraft in a cell inside [`WINDOW_NS`] that make an area. Ours: 3, so that one aircraft
/// with a bad transponder or two with the same fault do not; there is no published count.
pub const MIN_AIRCRAFT: usize = 3;
/// The window the aircraft must fall in, nanoseconds. Ours: 5 minutes, longer than the 8 radar
/// results the check wants before it calls an aircraft suspect (about 40 to 100 s at a scan of 5
/// to 12 s) so aircraft that fail one after the other still meet.
pub const WINDOW_NS: i64 = 300_000_000_000;
/// An area clears when this long has passed with no event in its cell, nanoseconds. Ours: 10
/// minutes, twice the window, so a short gap in the traffic does not clear an area that is still
/// there.
pub const QUIET_NS: i64 = 600_000_000_000;
/// Aircraft kept for one cell and kind. The published count stops at this.
pub const MEMBERS: usize = 16;
/// Cells (a cell and a kind each) tracked at once.
pub const MAX_CELLS: usize = 128;
/// Areas published at once; more are counted in [`Interference::unlisted`].
pub const MAX_AREAS: usize = 32;

/// What the aircraft of an area have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AreaKind {
    /// Reported positions that radar plots do not confirm (the check's suspects).
    Disagreement,
    /// Position integrity lost (a report that fails the 14 CFR 91.227 bar after one that met it).
    Integrity,
}

/// One area, as published. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    /// The cell's south-west corner, in cells of [`CELL_E7`] (latitude cell, longitude cell).
    pub lat_cell: i32,
    pub lon_cell: i32,
    pub kind: AreaKind,
    /// The most distinct aircraft inside one window since the area began, at most [`MEMBERS`].
    pub aircraft: u16,
    /// The time of the earliest first event, in the window the area began in, of the aircraft that
    /// made it, nanoseconds.
    pub first_ns: i64,
    /// The time of the newest event in the cell, nanoseconds.
    pub last_ns: i64,
}

impl Area {
    /// The corners of the cell, south-west, south-east, north-east, north-west, each as
    /// (latitude, longitude) in 1e-7 degree; `None` where a corner would be off the globe.
    pub fn corners(&self) -> Option<[(i32, i32); 4]> {
        let lat0 = self.lat_cell.checked_mul(CELL_E7)?;
        let lon0 = self.lon_cell.checked_mul(CELL_E7)?;
        let lat1 = lat0.checked_add(CELL_E7)?;
        let lon1 = lon0.checked_add(CELL_E7)?;
        Some([(lat0, lon0), (lat0, lon1), (lat1, lon1), (lat1, lon0)])
    }
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    lat_cell: i32,
    lon_cell: i32,
    kind: AreaKind,
    /// Each aircraft with the time of its first event in the window and of its newest.
    members: [(u32, i64, i64); MEMBERS],
    len: usize,
    active: bool,
    peak: u16,
    first_ns: i64,
    last_ns: i64,
}

/// What the grid did, for the frame's counts. Counts saturate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GridCounts {
    /// Events taken.
    pub events: u64,
    /// Events dropped because every cell was held by an active area.
    pub cells_full: u64,
    /// Areas begun, and areas cleared by the quiet time.
    pub begun: u64,
    pub cleared: u64,
}

/// The grid. A7.2: cold struct (one per session with the check on).
#[derive(Debug)]
pub struct Interference {
    cells: Vec<Cell>,
    areas: Vec<Area>,
    unlisted: u32,
    counts: GridCounts,
}

fn cell_of(lat_e7: i32, lon_e7: i32) -> (i32, i32) {
    (lat_e7.div_euclid(CELL_E7), lon_e7.div_euclid(CELL_E7))
}

impl Default for Interference {
    fn default() -> Self {
        Self::new()
    }
}

impl Interference {
    /// An empty grid with its tables reserved.
    pub fn new() -> Self {
        Self {
            cells: Vec::with_capacity(MAX_CELLS),
            areas: Vec::with_capacity(MAX_AREAS),
            unlisted: 0,
            counts: GridCounts::default(),
        }
    }

    /// Bytes reserved, from the capacities.
    pub fn reserved_bytes(&self) -> usize {
        self.cells.capacity() * core::mem::size_of::<Cell>()
            + self.areas.capacity() * core::mem::size_of::<Area>()
    }

    /// The areas now, ordered by cell then kind, at most [`MAX_AREAS`].
    pub fn areas(&self) -> &[Area] {
        &self.areas
    }

    /// Active areas past [`MAX_AREAS`] that are not in [`Self::areas`].
    pub fn unlisted(&self) -> u32 {
        self.unlisted
    }

    /// What the grid counted.
    pub fn counts(&self) -> GridCounts {
        self.counts
    }

    /// Takes one event: aircraft `address`, at (`lat_e7`, `lon_e7`), at `t_ns`.
    pub fn note(&mut self, kind: AreaKind, address: u32, (lat_e7, lon_e7): (i32, i32), t_ns: i64) {
        self.counts.events = self.counts.events.saturating_add(1);
        let (lat_cell, lon_cell) = cell_of(lat_e7, lon_e7);
        let at = match self.find(lat_cell, lon_cell, kind) {
            Some(i) => i,
            None => match self.make_room() {
                Some(()) => {
                    self.cells.push(Cell {
                        lat_cell,
                        lon_cell,
                        kind,
                        members: [(0, 0, 0); MEMBERS],
                        len: 0,
                        active: false,
                        peak: 0,
                        first_ns: t_ns,
                        last_ns: t_ns,
                    });
                    self.cells.len() - 1
                }
                None => {
                    self.counts.cells_full = self.counts.cells_full.saturating_add(1);
                    return;
                }
            },
        };
        let mut begun = false;
        if let Some(cell) = self.cells.get_mut(at) {
            begun = cell.take(address, t_ns);
        }
        if begun {
            self.counts.begun = self.counts.begun.saturating_add(1);
        }
    }

    /// Moves the grid to `now_ns`: clears the areas quiet for [`QUIET_NS`], frees the cells with
    /// no aircraft left in the window, and makes the list of areas.
    pub fn advance(&mut self, now_ns: i64) {
        let mut cleared = 0u64;
        self.cells.retain_mut(|cell| {
            if cell.active && now_ns.saturating_sub(cell.last_ns) > QUIET_NS {
                cell.active = false;
                cleared += 1;
            }
            cell.expire(now_ns);
            cell.active || cell.len > 0
        });
        self.counts.cleared = self.counts.cleared.saturating_add(cleared);
        self.areas.clear();
        // The cells are kept in cell order, so the list is too and no list is made to sort.
        self.cells
            .sort_unstable_by_key(|c| (c.lat_cell, c.lon_cell, c.kind));
        let mut active = 0usize;
        for cell in self.cells.iter().filter(|c| c.active) {
            active += 1;
            if self.areas.len() < MAX_AREAS {
                self.areas.push(Area {
                    lat_cell: cell.lat_cell,
                    lon_cell: cell.lon_cell,
                    kind: cell.kind,
                    aircraft: cell.peak,
                    first_ns: cell.first_ns,
                    last_ns: cell.last_ns,
                });
            }
        }
        self.unlisted = u32::try_from(active.saturating_sub(MAX_AREAS)).unwrap_or(u32::MAX);
    }

    fn find(&self, lat_cell: i32, lon_cell: i32, kind: AreaKind) -> Option<usize> {
        self.cells
            .iter()
            .position(|c| c.lat_cell == lat_cell && c.lon_cell == lon_cell && c.kind == kind)
    }

    /// Room for one more cell: a free place, or the cell that is not an area with the oldest event.
    fn make_room(&mut self) -> Option<()> {
        if self.cells.len() < MAX_CELLS {
            return Some(());
        }
        let victim = self
            .cells
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.active)
            .min_by(|(i, a), (j, b)| match a.last_ns.cmp(&b.last_ns) {
                Ordering::Equal => i.cmp(j),
                other => other,
            })
            .map(|(i, _)| i)?;
        self.cells.swap_remove(victim);
        Some(())
    }
}

impl Cell {
    /// Drops the members older than the window before `now_ns`.
    fn expire(&mut self, now_ns: i64) {
        let mut kept = 0usize;
        for i in 0..self.len {
            let member = self
                .members
                .get(i)
                .copied()
                .unwrap_or((0, i64::MIN, i64::MIN));
            if now_ns.saturating_sub(member.2) <= WINDOW_NS {
                if let Some(slot) = self.members.get_mut(kept) {
                    *slot = member;
                }
                kept += 1;
            }
        }
        self.len = kept;
    }

    /// Takes the event; returns whether it made the cell an area.
    fn take(&mut self, address: u32, t_ns: i64) -> bool {
        self.expire(t_ns);
        let live = self.members.get(..self.len).unwrap_or(&[]);
        match live.iter().position(|m| m.0 == address) {
            Some(i) => {
                if let Some(m) = self.members.get_mut(i) {
                    m.2 = m.2.max(t_ns);
                }
            }
            None if self.len < MEMBERS => {
                if let Some(m) = self.members.get_mut(self.len) {
                    *m = (address, t_ns, t_ns);
                }
                self.len += 1;
            }
            None => {
                // Full: the oldest takes the place, the lower address on a tie.
                let oldest = live
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, m)| (m.2, m.0))
                    .map(|(i, _)| i);
                if let Some(m) = oldest.and_then(|i| self.members.get_mut(i)) {
                    *m = (address, t_ns, t_ns);
                }
            }
        }
        self.last_ns = self.last_ns.max(t_ns);
        let now_len = u16::try_from(self.len).unwrap_or(u16::MAX);
        let mut begun = false;
        if self.active {
            self.peak = self.peak.max(now_len);
        } else if self.len >= MIN_AIRCRAFT {
            self.active = true;
            self.peak = now_len;
            self.first_ns = self
                .members
                .get(..self.len)
                .unwrap_or(&[])
                .iter()
                .map(|m| m.1)
                .min()
                .unwrap_or(t_ns);
            begun = true;
        }
        begun
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;
    // A point inside the cell (lat cell 80, lon cell -176): 40.2 N, 88.1 W.
    const P: (i32, i32) = (402_000_000, -881_000_000);

    // REQ: OA-REG-107
    #[test]
    fn the_cell_is_half_a_degree_and_floors_toward_the_south_west() {
        assert_eq!(cell_of(402_000_000, -881_000_000), (80, -177));
        assert_eq!(cell_of(400_000_000, -880_000_000), (80, -176));
        assert_eq!(cell_of(399_999_999, -880_000_001), (79, -177));
        assert_eq!(cell_of(0, 0), (0, 0));
        assert_eq!(cell_of(-1, -1), (-1, -1));
        assert_eq!(CELL_E7, 5_000_000);
    }

    // The area begins at the third distinct aircraft, not the second, and not for one aircraft
    // reporting three times.
    // REQ: OA-REG-107
    #[test]
    fn an_area_begins_at_three_distinct_aircraft_inside_the_window() {
        let mut g = Interference::new();
        g.note(AreaKind::Disagreement, 1, P, 10 * S);
        g.note(AreaKind::Disagreement, 1, P, 11 * S);
        g.note(AreaKind::Disagreement, 1, P, 12 * S);
        g.note(AreaKind::Disagreement, 2, P, 13 * S);
        g.advance(14 * S);
        assert!(g.areas().is_empty());
        g.note(AreaKind::Disagreement, 3, P, 15 * S);
        g.advance(16 * S);
        assert_eq!(
            g.areas(),
            &[Area {
                lat_cell: 80,
                lon_cell: -177,
                kind: AreaKind::Disagreement,
                aircraft: 3,
                first_ns: 10 * S,
                last_ns: 15 * S,
            }]
        );
        assert_eq!(g.counts().begun, 1);
    }

    // Aircraft 300 s apart do not meet; 300 s exactly do.
    // REQ: OA-REG-107
    #[test]
    fn the_window_is_five_minutes_and_includes_its_edge() {
        let mut g = Interference::new();
        g.note(AreaKind::Integrity, 1, P, 0);
        g.note(AreaKind::Integrity, 2, P, 100 * S);
        g.note(AreaKind::Integrity, 3, P, 300 * S + 1);
        g.advance(301 * S);
        assert!(g.areas().is_empty(), "the first is one nanosecond too old");
        let mut g = Interference::new();
        g.note(AreaKind::Integrity, 1, P, 0);
        g.note(AreaKind::Integrity, 2, P, 100 * S);
        g.note(AreaKind::Integrity, 3, P, 300 * S);
        g.advance(301 * S);
        assert_eq!(g.areas().len(), 1);
    }

    // A kind never counts toward the other, and two cells never share their aircraft.
    // REQ: OA-REG-107
    #[test]
    fn kinds_and_cells_are_counted_apart() {
        let mut g = Interference::new();
        g.note(AreaKind::Disagreement, 1, P, S);
        g.note(AreaKind::Integrity, 2, P, S);
        g.note(AreaKind::Disagreement, 3, (P.0 + CELL_E7, P.1), S);
        g.advance(2 * S);
        assert!(g.areas().is_empty());
    }

    // The area stays while events come, goes 600 s after the last, and the edge is kept.
    // REQ: OA-REG-107
    #[test]
    fn an_area_clears_after_ten_quiet_minutes() {
        let mut g = Interference::new();
        for (i, a) in [1u32, 2, 3].into_iter().enumerate() {
            g.note(AreaKind::Disagreement, a, P, (i as i64) * S);
        }
        g.advance(2 * S + QUIET_NS);
        assert_eq!(
            g.areas().len(),
            1,
            "600 s after the last event it is still there"
        );
        g.advance(2 * S + QUIET_NS + 1);
        assert!(g.areas().is_empty());
        assert_eq!(g.counts().cleared, 1);
        assert!(g.cells.is_empty(), "the cell is freed");
    }

    // A later event keeps the area, and the count is the most seen in a window.
    // REQ: OA-REG-107
    #[test]
    fn a_later_event_keeps_the_area_and_the_count_is_the_peak() {
        let mut g = Interference::new();
        for (i, a) in [1u32, 2, 3, 4].into_iter().enumerate() {
            g.note(AreaKind::Disagreement, a, P, (i as i64) * S);
        }
        g.note(AreaKind::Disagreement, 1, P, 500 * S);
        g.advance(1_000 * S);
        let area = g.areas()[0];
        assert_eq!(
            (area.aircraft, area.first_ns, area.last_ns),
            (4, 0, 500 * S)
        );
        g.advance(1_100 * S + 1);
        assert!(g.areas().is_empty());
    }

    // The member list and the area list are bounded and the overflow is counted.
    // REQ: OA-REG-107
    #[test]
    fn the_tables_are_bounded_and_overflow_is_counted() {
        let mut g = Interference::new();
        for a in 0..40u32 {
            g.note(AreaKind::Integrity, a, P, S + i64::from(a));
        }
        g.advance(100 * S);
        assert_eq!(g.areas()[0].aircraft, MEMBERS as u16);
        let mut g = Interference::new();
        for cell in 0..(MAX_AREAS as i32 + 5) {
            for a in 0..3u32 {
                g.note(AreaKind::Integrity, a, (P.0, cell * CELL_E7), S);
            }
        }
        g.advance(2 * S);
        assert_eq!(g.areas().len(), MAX_AREAS);
        assert_eq!(g.unlisted(), 5);
        // Every cell held by an area: a new cell's event is dropped and counted.
        let mut g = Interference::new();
        for cell in 0..MAX_CELLS as i32 {
            for a in 0..3u32 {
                g.note(AreaKind::Integrity, a, (P.0, cell * CELL_E7), S);
            }
        }
        g.note(AreaKind::Integrity, 9, (P.0 + 10 * CELL_E7, P.1), S);
        assert_eq!(g.counts().cells_full, 1);
    }

    // A cell that is not an area gives way to a new one, the one with the oldest event first.
    // REQ: OA-REG-107
    #[test]
    fn a_cell_that_is_not_an_area_gives_way_when_the_table_is_full() {
        let mut g = Interference::new();
        for cell in 0..MAX_CELLS as i32 {
            g.note(
                AreaKind::Integrity,
                1,
                (P.0, cell * CELL_E7),
                10 * S + i64::from(cell),
            );
        }
        g.note(AreaKind::Integrity, 2, (P.0 + 10 * CELL_E7, P.1), 20 * S);
        assert_eq!(g.counts().cells_full, 0);
        assert_eq!(g.cells.len(), MAX_CELLS);
        assert!(g
            .find(P.0.div_euclid(CELL_E7), 0, AreaKind::Integrity)
            .is_none());
    }

    // The outline is the cell's four corners; a cell off the globe has none.
    // REQ: OA-REG-107
    #[test]
    fn corners_are_the_cell_edges() {
        let a = Area {
            lat_cell: 80,
            lon_cell: -177,
            kind: AreaKind::Integrity,
            aircraft: 3,
            first_ns: 0,
            last_ns: 0,
        };
        assert_eq!(
            a.corners(),
            Some([
                (400_000_000, -885_000_000),
                (400_000_000, -880_000_000),
                (405_000_000, -880_000_000),
                (405_000_000, -885_000_000)
            ])
        );
        let off = Area {
            lat_cell: i32::MAX,
            ..a
        };
        assert_eq!(off.corners(), None);
    }

    // The same events give the same list.
    // REQ: OA-REG-107
    #[test]
    fn the_same_events_give_the_same_areas() {
        let run = || {
            let mut g = Interference::new();
            for (i, a) in [5u32, 3, 9, 1].into_iter().enumerate() {
                g.note(AreaKind::Disagreement, a, P, (i as i64) * S);
                g.note(AreaKind::Integrity, a, (P.0 + CELL_E7, P.1), (i as i64) * S);
            }
            g.advance(10 * S);
            g.areas().to_vec()
        };
        assert_eq!(run(), run());
        assert_eq!(run().len(), 2);
    }
}
