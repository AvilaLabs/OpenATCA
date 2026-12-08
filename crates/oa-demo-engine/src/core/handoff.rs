//! Class: core (RULESET B1, B7). Who holds each flight of the recorded demo, and the handoffs with the
//! four named neighbours (OA-DEMO-009). A flight that was never handed off has no entry and is drawn
//! as it always was; a flight a script put in a neighbour's hands, or one the controller took or
//! offered, has one. A flight with no entry is not held by this position and cannot be offered. A neighbour takes a flight offered to it [`NEIGHBOUR_ACCEPT_MS`] after the offer, which is a
//! demo assumption: there is no real neighbour.

extern crate alloc;
use alloc::vec::Vec;
use oa_display::core::console::DemoUnit;
use oa_display::core::traffic::{BlockOwnership, Ownership};

/// The time a neighbour takes to accept a flight offered to it, milliseconds.
pub const NEIGHBOUR_ACCEPT_MS: u64 = 10_000;
/// The most flights the table holds.
pub const MAX_HANDOFFS: usize = 1_024;

/// The refusal for a flight no neighbour has offered.
pub const NOT_OFFERED: &str = "NO HANDOFF OFFERED BY THAT UNIT";
/// The refusal for an offer of a flight that this position does not hold.
pub const NOT_HELD: &str = "YOU DO NOT HOLD THAT FLIGHT";
/// The refusal for an offer of a flight already offered.
pub const ALREADY_OFFERED: &str = "HANDOFF ALREADY OFFERED";
/// The refusal when the table is full.
pub const TABLE_FULL: &str = "TOO MANY HANDOFFS";

/// Where a flight is in a handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per flight handed off.
pub enum Handoff {
    /// A neighbour holds it and has not offered it yet.
    Held(DemoUnit),
    /// A neighbour has offered it to this position.
    OfferedToUs(DemoUnit),
    /// This position holds it.
    Ours,
    /// This position offered it to `to`, which takes it at `accept_ms`.
    OfferedBy { to: DemoUnit, accept_ms: u64 },
    /// The neighbour took it.
    Given(DemoUnit),
}

impl Handoff {
    /// Whether this position owns the flight: it does until a neighbour takes it.
    pub const fn ownership(self) -> Ownership {
        match self {
            Self::Ours | Self::OfferedBy { .. } => Ownership::Owned,
            Self::Held(_) | Self::OfferedToUs(_) | Self::Given(_) => Ownership::NotOwned,
        }
    }
}

/// The handoff state by aircraft address, in address order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffTable {
    rows: Vec<(u32, Handoff)>,
}

impl HandoffTable {
    /// An empty table, with room for [`MAX_HANDOFFS`].
    pub fn new() -> Self {
        Self {
            rows: Vec::with_capacity(MAX_HANDOFFS),
        }
    }

    /// The state of a flight, if it has one.
    pub fn get(&self, address: u32) -> Option<Handoff> {
        self.rows
            .binary_search_by_key(&address, |row| row.0)
            .ok()
            .and_then(|at| self.rows.get(at))
            .map(|row| row.1)
    }

    fn set(&mut self, address: u32, state: Handoff) -> Result<(), &'static str> {
        match self.rows.binary_search_by_key(&address, |row| row.0) {
            Ok(at) => {
                if let Some(row) = self.rows.get_mut(at) {
                    row.1 = state;
                }
                Ok(())
            }
            Err(at) => {
                if self.rows.len() >= MAX_HANDOFFS {
                    return Err(TABLE_FULL);
                }
                self.rows.insert(at, (address, state));
                Ok(())
            }
        }
    }

    /// A script puts the flight in the hands of a neighbour.
    pub fn hold(&mut self, address: u32, unit: DemoUnit) -> Result<(), &'static str> {
        self.set(address, Handoff::Held(unit))
    }

    /// A script makes the neighbour that holds the flight offer it; returns that neighbour.
    pub fn offered_by_neighbour(&mut self, address: u32) -> Result<DemoUnit, &'static str> {
        match self.get(address) {
            Some(Handoff::Held(unit)) => {
                self.set(address, Handoff::OfferedToUs(unit))?;
                Ok(unit)
            }
            _ => Err(NOT_OFFERED),
        }
    }

    /// A flight this position holds by its sector, which no handoff has touched, is entered as ours so that it can
    /// be offered.
    pub fn claim(&mut self, address: u32) -> Result<(), &'static str> {
        match self.get(address) {
            None => self.set(address, Handoff::Ours),
            Some(_) => Ok(()),
        }
    }

    /// `HO_ACCEPT unit`: the controller accepts a flight that `unit` offered.
    pub fn accept(&mut self, address: u32, unit: DemoUnit) -> Result<(), &'static str> {
        match self.get(address) {
            Some(Handoff::OfferedToUs(from)) if from == unit => self.set(address, Handoff::Ours),
            _ => Err(NOT_OFFERED),
        }
    }

    /// `HO_OFFER unit`: the controller offers a flight it holds; the neighbour takes it
    /// [`NEIGHBOUR_ACCEPT_MS`] after `now_ms`. Only a flight a handoff has given to this position is
    /// held by it: a flight with no entry is not.
    pub fn offer(&mut self, address: u32, unit: DemoUnit, now_ms: u64) -> Result<(), &'static str> {
        match self.get(address) {
            Some(Handoff::Ours) => self.set(
                address,
                Handoff::OfferedBy {
                    to: unit,
                    accept_ms: now_ms.saturating_add(NEIGHBOUR_ACCEPT_MS),
                },
            ),
            Some(Handoff::OfferedBy { .. }) => Err(ALREADY_OFFERED),
            Some(_) | None => Err(NOT_HELD),
        }
    }

    /// The neighbours that take their flight by `now_ms`: each flight moves to [`Handoff::Given`] and
    /// is appended to `taken`, in address order.
    pub fn take_due(&mut self, now_ms: u64, taken: &mut Vec<(u32, DemoUnit)>) {
        for row in &mut self.rows {
            if let Handoff::OfferedBy { to, accept_ms } = row.1 {
                if accept_ms <= now_ms {
                    row.1 = Handoff::Given(to);
                    taken.push((row.0, to));
                }
            }
        }
    }

    /// The owner of each flight with a state, in address order, for the frame.
    pub fn ownership(&self, out: &mut Vec<BlockOwnership>) {
        out.clear();
        out.extend(self.rows.iter().map(|&(address, state)| BlockOwnership {
            address,
            owner: state.ownership(),
        }));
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
    use alloc::vec;

    // REQ: OA-DEMO-009
    #[test]
    fn a_flight_is_accepted_only_from_the_unit_that_offered_it() {
        let mut t = HandoffTable::new();
        assert_eq!(t.get(7), None);
        assert_eq!(t.accept(7, DemoUnit::West), Err(NOT_OFFERED));
        t.hold(7, DemoUnit::West).unwrap();
        assert_eq!(t.get(7), Some(Handoff::Held(DemoUnit::West)));
        assert_eq!(t.get(7).map(Handoff::ownership), Some(Ownership::NotOwned));
        // Held is not offered.
        assert_eq!(t.accept(7, DemoUnit::West), Err(NOT_OFFERED));
        assert_eq!(t.offered_by_neighbour(7), Ok(DemoUnit::West));
        assert_eq!(t.get(7), Some(Handoff::OfferedToUs(DemoUnit::West)));
        assert_eq!(t.get(7).map(Handoff::ownership), Some(Ownership::NotOwned));
        assert_eq!(t.offered_by_neighbour(7), Err(NOT_OFFERED));
        assert_eq!(t.accept(7, DemoUnit::East), Err(NOT_OFFERED));
        assert_eq!(t.offer(7, DemoUnit::East, 0), Err(NOT_HELD));
        assert_eq!(t.accept(7, DemoUnit::West), Ok(()));
        assert_eq!(t.get(7), Some(Handoff::Ours));
        assert_eq!(t.get(7).map(Handoff::ownership), Some(Ownership::Owned));
        // A flight no one has offered, and one with no state.
        assert_eq!(t.offered_by_neighbour(8), Err(NOT_OFFERED));
        assert_eq!(t.accept(8, DemoUnit::West), Err(NOT_OFFERED));
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_neighbour_takes_an_offered_flight_exactly_ten_seconds_after_the_offer() {
        let mut t = HandoffTable::new();
        // A flight with no state is not held by this position and cannot be offered.
        assert_eq!(t.offer(5, DemoUnit::East, 1_000), Err(NOT_HELD));
        assert_eq!(t.get(5), None);
        // A flight handed to this position can.
        t.hold(5, DemoUnit::West).unwrap();
        t.offered_by_neighbour(5).unwrap();
        t.accept(5, DemoUnit::West).unwrap();
        assert_eq!(t.offer(5, DemoUnit::East, 1_000), Ok(()));
        assert_eq!(
            t.get(5),
            Some(Handoff::OfferedBy {
                to: DemoUnit::East,
                accept_ms: 11_000
            })
        );
        assert_eq!(t.get(5).map(Handoff::ownership), Some(Ownership::Owned));
        assert_eq!(t.offer(5, DemoUnit::West, 2_000), Err(ALREADY_OFFERED));
        let mut taken = Vec::new();
        t.take_due(10_999, &mut taken);
        assert!(taken.is_empty());
        assert_eq!(t.get(5).map(Handoff::ownership), Some(Ownership::Owned));
        t.take_due(11_000, &mut taken);
        assert_eq!(taken, [(5, DemoUnit::East)]);
        assert_eq!(t.get(5), Some(Handoff::Given(DemoUnit::East)));
        assert_eq!(t.get(5).map(Handoff::ownership), Some(Ownership::NotOwned));
        // Taken once only.
        t.take_due(99_000, &mut taken);
        assert_eq!(taken.len(), 1);
        // A flight that was given away cannot be offered again.
        assert_eq!(t.offer(5, DemoUnit::West, 20_000), Err(NOT_HELD));
        // A flight this position holds after an accepted handoff can.
        t.hold(6, DemoUnit::North).unwrap();
        t.offered_by_neighbour(6).unwrap();
        t.accept(6, DemoUnit::North).unwrap();
        assert_eq!(t.offer(6, DemoUnit::South, 0), Ok(()));
        // The deadline saturates rather than wrapping.
        t.hold(9, DemoUnit::North).unwrap();
        t.offered_by_neighbour(9).unwrap();
        t.accept(9, DemoUnit::North).unwrap();
        assert_eq!(t.offer(9, DemoUnit::West, u64::MAX), Ok(()));
        assert_eq!(
            t.get(9),
            Some(Handoff::OfferedBy {
                to: DemoUnit::West,
                accept_ms: u64::MAX
            })
        );
    }

    // REQ: OA-DEMO-009
    #[test]
    fn the_frame_gets_the_owner_of_each_flight_in_address_order_and_the_table_is_bounded() {
        let mut t = HandoffTable::new();
        t.hold(30, DemoUnit::West).unwrap();
        t.hold(10, DemoUnit::North).unwrap();
        t.offered_by_neighbour(10).unwrap();
        t.accept(10, DemoUnit::North).unwrap();
        t.offer(10, DemoUnit::East, 0).unwrap();
        t.hold(20, DemoUnit::South).unwrap();
        let mut out = vec![BlockOwnership {
            address: 99,
            owner: Ownership::Owned,
        }];
        t.ownership(&mut out);
        let got: Vec<(u32, Ownership)> = out.iter().map(|o| (o.address, o.owner)).collect();
        assert_eq!(
            got,
            [
                (10, Ownership::Owned),
                (20, Ownership::NotOwned),
                (30, Ownership::NotOwned)
            ]
        );
        // The table takes MAX_HANDOFFS flights and refuses one more; one it has can still change.
        let mut t = HandoffTable::new();
        for address in 0..MAX_HANDOFFS as u32 {
            t.hold(address + 1, DemoUnit::West).unwrap();
        }
        assert_eq!(t.hold(100_000, DemoUnit::West), Err(TABLE_FULL));
        // An offer never adds a row: a flight with no entry is refused as not held, full or not.
        assert_eq!(t.offer(100_000, DemoUnit::East, 0), Err(NOT_HELD));
        assert_eq!(t.get(100_000), None);
        assert_eq!(t.hold(1, DemoUnit::East), Ok(()));
        assert_eq!(t.get(1), Some(Handoff::Held(DemoUnit::East)));
        assert_eq!(
            t.get(MAX_HANDOFFS as u32),
            Some(Handoff::Held(DemoUnit::West))
        );
        assert_eq!(t.get(MAX_HANDOFFS as u32 + 1), None);
    }
}
