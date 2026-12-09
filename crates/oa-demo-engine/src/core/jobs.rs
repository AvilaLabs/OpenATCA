//! Class: core (RULESET B1, B7). The job of the worked position in free play (OA-DEMO-023): every aircraft about to
//! enter its airspace is offered to it by the neighbour that holds it, [`LOOKAHEAD_S`] seconds before the boundary; every
//! aircraft it owns that is about to leave is the controller's to hand off; one that reaches the boundary with no handoff
//! stays owned and is counted on the status row. The neighbour that holds an aircraft is the one on the side of the
//! sector it comes from. Positions are carried ahead by the tracker's own velocity and climb rate, so the offer
//! is a function of the reports taken and nothing else, and a log replays to the same offers.

extern crate alloc;
use super::handoff::Handoff;
use super::tracker_predict;
use super::{point_in_ring, synthetic_address, DemoEngine};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use oa_display::core::console::DemoUnit;

/// How far ahead of the boundary an inbound aircraft is offered, and how far ahead an outbound one is expected to be
/// handed off, seconds.
pub const LOOKAHEAD_S: f64 = 120.0;
/// Metres in a degree of latitude.
const M_PER_DEG: f64 = 111_320.0;
/// The cosine of the latitude of the demo's airspace (about 39.8 degrees north), for east-west distances.
const COS_LAT: f64 = 0.768;

/// The neighbour on the side an offset from the middle of the sector is on, `north` and `east` in the same units: the
/// larger of the two decides, east or west by the sign of `east`, north or south by the sign of `north`. An aircraft
/// at the middle itself is the southern neighbour's.
fn side_of_offset(north: f64, east: f64) -> DemoUnit {
    if east.abs() > north.abs() {
        if oa_math::is_sign_negative_canon_f64(east) {
            DemoUnit::West
        } else {
            DemoUnit::East
        }
    } else if north > 0.0 {
        DemoUnit::North
    } else {
        DemoUnit::South
    }
}

/// What the job of a position has come to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, one per engine.
pub struct JobCounts {
    /// Aircraft a neighbour has offered to this position.
    pub offers_in: u64,
    /// Aircraft a neighbour has taken from this position.
    pub handoffs_out: u64,
    /// Owned aircraft that reached the boundary with no handoff, and stayed owned.
    pub no_handoff: u64,
}

/// An aircraft's address and track row, whether it is in the airspace now, and whether it will be in 120 s.
type Forecast = (u32, oa_track_core::types::OutRow, bool, bool);

/// The state the job keeps between seconds.
#[derive(Clone, Debug, Default)]
// A7.2: cold struct, one per engine.
pub(super) struct JobState {
    pub on: bool,
    pub counts: JobCounts,
    /// Whether each aircraft was inside the airspace a second ago, by address.
    inside: BTreeMap<u32, bool>,
}

impl DemoEngine {
    /// Turns the job on for free play. A scenario scripts its own neighbours and leaves it off.
    pub fn set_job_loop(&mut self, on: bool) {
        self.job.on = on;
    }

    /// The offers in, handoffs out and aircraft that left with none.
    pub fn job_counts(&self) -> JobCounts {
        self.job.counts
    }

    /// The words on the status row: nothing when the job is off.
    pub(super) fn job_status_text(&self) -> String {
        if !self.job.on {
            return String::new();
        }
        let c = self.job.counts;
        format!(
            "IN {}  OUT {}  LEFT UNHANDED {}",
            c.offers_in, c.handoffs_out, c.no_handoff
        )
    }

    /// Whether a point is in this position's airspace: its ring and its band.
    fn in_airspace(&self, lat_e7: i32, lon_e7: i32, alt_ft: f32) -> bool {
        let (floor, ceiling) = self.sector_position.band_ft();
        alt_ft.is_finite()
            && (floor..=ceiling).contains(&(alt_ft as i32))
            && point_in_ring(&self.sector_ring, lat_e7, lon_e7)
    }

    /// The neighbour on the side of the sector a point is on.
    fn side_of(&self, lat_e7: i32, lon_e7: i32) -> DemoUnit {
        let n = self.sector_ring.len().max(1) as i64;
        let (la, lo) = self.sector_ring.iter().fold((0_i64, 0_i64), |a, p| {
            (a.0 + i64::from(p.0), a.1 + i64::from(p.1))
        });
        let north = f64::from(lat_e7) - (la / n) as f64;
        let east = (f64::from(lon_e7) - (lo / n) as f64) * COS_LAT;
        side_of_offset(north, east)
    }

    /// An aircraft's address and track row, whether it is in the airspace now, and whether it will be
    /// [`LOOKAHEAD_S`] seconds on, carried by its velocity and climb rate.
    fn forecast(&self, ix: usize) -> Option<Forecast> {
        let history = self.histories.get(ix)?;
        if !history.present {
            return None;
        }
        let key = synthetic_address(u16::try_from(ix).ok()?);
        let (row, _, _) = tracker_predict(&self.tracker, key, self.current_ns)?;
        if !row.alt_ft.is_finite() {
            return None;
        }
        let now = self.in_airspace(row.lat_e7, row.lon_e7, row.alt_ft);
        let lat =
            row.lat_e7 + (f64::from(row.vel_north_mps) * LOOKAHEAD_S / M_PER_DEG * 1e7) as i32;
        let lon = row.lon_e7
            + (f64::from(row.vel_east_mps) * LOOKAHEAD_S / (M_PER_DEG * COS_LAT) * 1e7) as i32;
        let alt = row.alt_ft + (f64::from(row.vrate_fpm) * LOOKAHEAD_S / 60.0) as f32;
        Some((history.address, row, now, self.in_airspace(lat, lon, alt)))
    }

    /// The aircraft this position owns that will have left the airspace within [`LOOKAHEAD_S`] seconds: the
    /// ones the controller is to hand off.
    pub fn leaving_soon(&self) -> alloc::vec::Vec<u32> {
        (0..self.histories.len())
            .filter_map(|ix| self.forecast(ix))
            .filter(|&(address, _, now, soon)| {
                now && !soon && matches!(self.handoffs.get(address), None | Some(Handoff::Ours))
            })
            .map(|f| f.0)
            .collect()
    }

    /// The aircraft a neighbour has offered to this position and it has not accepted.
    pub fn offered_to_us(&self) -> alloc::vec::Vec<u32> {
        let mut list: alloc::vec::Vec<u32> = self
            .histories
            .iter()
            .filter(|h| {
                h.present && matches!(self.handoffs.get(h.address), Some(Handoff::OfferedToUs(_)))
            })
            .map(|h| h.address)
            .collect();
        list.sort_unstable();
        list.dedup();
        list
    }

    /// The name an aircraft is entered by: its callsign.
    pub fn callsign_of(&self, address: u32) -> String {
        self.name_of(address)
    }

    /// One second of the job: offers the aircraft about to enter, and counts those that left unhanded.
    pub(super) fn job_tick(&mut self, virtual_ms: u64) {
        if !self.job.on || self.sector_ring.is_empty() {
            return;
        }
        // Once a second of session time: the engine is advanced by whole seconds, and an entry's own advance
        // between them reads the same tracks.
        if virtual_ms % 1_000 != 0 {
            return;
        }
        for ix in 0..self.histories.len() {
            let Some((address, row, now, soon)) = self.forecast(ix) else {
                continue;
            };
            let was = self.job.inside.insert(address, now);
            match self.handoffs.get(address) {
                None | Some(Handoff::Ours) if was == Some(true) && !now => {
                    // Reached the boundary still ours: it stays ours, and is counted.
                    if self.handoffs.claim(address).is_ok() {
                        self.job.counts.no_handoff += 1;
                    }
                }
                None if !now && soon && was != Some(true) => {
                    let unit = self.side_of(row.lat_e7, row.lon_e7);
                    if self.handoffs.hold(address, unit).is_ok()
                        && self.handoffs.offered_by_neighbour(address).is_ok()
                    {
                        self.job.counts.offers_in += 1;
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The side of the sector an aircraft is on: the larger offset decides, the sign picks the neighbour, and the middle
    // itself is the southern one's. REQ: OA-DEMO-023
    #[test]
    fn the_larger_offset_picks_the_side_and_its_sign_the_neighbour() {
        assert_eq!(side_of_offset(0.0, 1.0), DemoUnit::East);
        assert_eq!(side_of_offset(0.0, -1.0), DemoUnit::West);
        assert_eq!(side_of_offset(1.0, 0.0), DemoUnit::North);
        assert_eq!(side_of_offset(-1.0, 0.0), DemoUnit::South);
        assert_eq!(side_of_offset(1.0, -2.0), DemoUnit::West);
        assert_eq!(side_of_offset(1.0, 2.0), DemoUnit::East);
        assert_eq!(side_of_offset(2.0, 1.0), DemoUnit::North);
        assert_eq!(side_of_offset(-2.0, -1.0), DemoUnit::South);
        // Equal offsets: north or south decides.
        assert_eq!(side_of_offset(1.0, 1.0), DemoUnit::North);
        assert_eq!(side_of_offset(-1.0, 1.0), DemoUnit::South);
        assert_eq!(side_of_offset(0.0, 0.0), DemoUnit::South);
    }
}
