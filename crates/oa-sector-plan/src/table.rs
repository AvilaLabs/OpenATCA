//! The registered sectors and positions, the current configuration and the change itself.

use crate::decide::{decide, Decision, View};

mod state;
use crate::{
    Applied, Assignment, AuditRecord, Change, Counts, FlightRecord, HandoffFlag, PlanItem,
    PositionId, Refusal, SectorId, SectorMove, MAX_FLIGHTS, MAX_POSITIONS, MAX_SECTORS,
};
pub use state::{sector_plan_decode, sector_plan_encode};

/// The sectors, the positions and the configuration, with a version.
///
/// Both tables are kept sorted by identifier, so nothing depends on the order they were
/// registered in. All storage is inline; nothing allocates.
#[derive(Debug, Clone)]
// A7.2: one per controller room, not a hot record, size guard waived
pub struct SectorPlan {
    sectors: [SectorId; MAX_SECTORS],
    n_sectors: usize,
    positions: [PositionId; MAX_POSITIONS],
    n_positions: usize,
    /// For each sector (by sorted index), the sorted index of its position.
    holder: [u8; MAX_SECTORS],
    /// The configuration before the last accepted change.
    previous: [u8; MAX_SECTORS],
    has_previous: bool,
    configured: bool,
    version: u64,
    counts: Counts,
}

/// Inserts `id` into the sorted prefix `arr[..n]`; false when the array is full or `at` is wrong.
fn insert_sorted(arr: &mut [[u8; 8]], n: usize, at: usize, id: [u8; 8]) -> bool {
    if n >= arr.len() || at > n {
        return false;
    }
    arr.copy_within(at..n, at + 1);
    if let Some(slot) = arr.get_mut(at) {
        *slot = id;
        true
    } else {
        false
    }
}

fn find(arr: &[[u8; 8]], n: usize, id: &[u8; 8]) -> Result<usize, usize> {
    match arr.get(..n) {
        Some(s) => s.binary_search(id),
        None => Err(0),
    }
}

impl SectorPlan {
    /// An empty plan at `version`. Register sectors and positions, then [`Self::configure`].
    pub const fn new(version: u64) -> SectorPlan {
        SectorPlan {
            sectors: [[0; 8]; MAX_SECTORS],
            n_sectors: 0,
            positions: [[0; 8]; MAX_POSITIONS],
            n_positions: 0,
            holder: [0; MAX_SECTORS],
            previous: [0; MAX_SECTORS],
            has_previous: false,
            configured: false,
            version,
            counts: Counts::ZERO,
        }
    }

    fn refuse<T>(&mut self, reason: Refusal) -> Result<T, Refusal> {
        self.counts.note(reason);
        Err(reason)
    }

    /// Registers a basic sector. Only before [`Self::configure`].
    pub fn add_sector(&mut self, id: SectorId) -> Result<(), Refusal> {
        if self.configured {
            return self.refuse(Refusal::AlreadyConfigured);
        }
        if id == [0; 8] {
            return self.refuse(Refusal::IdNotStated);
        }
        match find(&self.sectors, self.n_sectors, &id) {
            Ok(_) => self.refuse(Refusal::DuplicateSector),
            Err(at) => {
                if self.n_sectors >= MAX_SECTORS {
                    return self.refuse(Refusal::SectorTableFull);
                }
                if insert_sorted(&mut self.sectors, self.n_sectors, at, id) {
                    self.n_sectors = self.n_sectors.saturating_add(1);
                    Ok(())
                } else {
                    self.refuse(Refusal::SectorTableFull)
                }
            }
        }
    }

    /// Registers a position. Only before [`Self::configure`].
    pub fn add_position(&mut self, id: PositionId) -> Result<(), Refusal> {
        if self.configured {
            return self.refuse(Refusal::AlreadyConfigured);
        }
        if id == [0; 8] {
            return self.refuse(Refusal::IdNotStated);
        }
        match find(&self.positions, self.n_positions, &id) {
            Ok(_) => self.refuse(Refusal::DuplicatePosition),
            Err(at) => {
                if self.n_positions >= MAX_POSITIONS {
                    return self.refuse(Refusal::PositionTableFull);
                }
                if insert_sorted(&mut self.positions, self.n_positions, at, id) {
                    self.n_positions = self.n_positions.saturating_add(1);
                    Ok(())
                } else {
                    self.refuse(Refusal::PositionTableFull)
                }
            }
        }
    }

    /// Sets the first configuration, at the version given to [`Self::new`], and closes the
    /// tables. It is checked as a change's target is; it is not counted as an accepted change.
    pub fn configure(&mut self, initial: &[Assignment]) -> Result<(), Refusal> {
        if self.configured {
            return self.refuse(Refusal::AlreadyConfigured);
        }
        match self.resolve(initial) {
            Ok(h) => {
                self.holder = h;
                self.configured = true;
                Ok(())
            }
            Err(r) => self.refuse(r),
        }
    }

    /// Checks a target and turns it into a position index per sector. Every fault is found
    /// before one is chosen, so the answer does not depend on the order of the lines.
    fn resolve(&self, target: &[Assignment]) -> Result<[u8; MAX_SECTORS], Refusal> {
        if target.len() > MAX_SECTORS {
            return Err(Refusal::TargetTooLong);
        }
        let mut held = [0u8; MAX_SECTORS];
        let mut seen = [false; MAX_SECTORS];
        let (mut unknown_sector, mut unknown_position, mut twice) = (false, false, false);
        for a in target {
            let s = find(&self.sectors, self.n_sectors, &a.sector);
            let p = find(&self.positions, self.n_positions, &a.position);
            unknown_sector |= s.is_err();
            unknown_position |= p.is_err();
            if let (Ok(s), Ok(p)) = (s, p) {
                if let (Some(seen_s), Some(held_s)) = (seen.get_mut(s), held.get_mut(s)) {
                    twice |= *seen_s;
                    *seen_s = true;
                    *held_s = u8::try_from(p).unwrap_or(0);
                }
            }
        }
        if unknown_sector {
            return Err(Refusal::UnknownSector);
        }
        if unknown_position {
            return Err(Refusal::UnknownPosition);
        }
        if twice {
            return Err(Refusal::SectorAssignedTwice);
        }
        if seen.iter().take(self.n_sectors).any(|s| !*s) {
            return Err(Refusal::SectorUnassigned);
        }
        Ok(held)
    }

    /// The current version.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether [`Self::configure`] has succeeded.
    pub fn is_configured(&self) -> bool {
        self.configured
    }

    /// The counts of accepted changes and of refusals.
    pub fn counts(&self) -> &Counts {
        &self.counts
    }

    /// How many sectors are registered.
    pub fn sector_count(&self) -> usize {
        self.n_sectors
    }

    /// How many positions are registered.
    pub fn position_count(&self) -> usize {
        self.n_positions
    }

    fn assignment_in(&self, held: &[u8; MAX_SECTORS], i: usize) -> Option<Assignment> {
        if !self.configured || i >= self.n_sectors {
            return None;
        }
        let sector = *self.sectors.get(i)?;
        let p = usize::from(*held.get(i)?);
        let position = *self.positions.get(p)?;
        Some(Assignment { sector, position })
    }

    /// Line `i` of the current configuration, ascending by sector.
    pub fn assignment_at(&self, i: usize) -> Option<Assignment> {
        self.assignment_in(&self.holder, i)
    }

    /// Line `i` of the configuration before the last accepted change, ascending by sector; `None`
    /// when there was no change yet. Passing these lines, with the current version, to
    /// [`Self::change`] is the undo.
    pub fn previous_assignment_at(&self, i: usize) -> Option<Assignment> {
        if self.has_previous {
            self.assignment_in(&self.previous, i)
        } else {
            None
        }
    }

    /// The position that holds `sector` now.
    pub fn holder_of(&self, sector: &SectorId) -> Option<PositionId> {
        let s = find(&self.sectors, self.n_sectors, sector).ok()?;
        self.assignment_at(s).map(|a| a.position)
    }

    /// Whether `other` has the same tables, configurations and version. The counts are not
    /// compared.
    pub fn same_state(&self, other: &SectorPlan) -> bool {
        self.sectors == other.sectors
            && self.n_sectors == other.n_sectors
            && self.positions == other.positions
            && self.n_positions == other.n_positions
            && self.holder == other.holder
            && self.previous == other.previous
            && self.has_previous == other.has_previous
            && self.configured == other.configured
            && self.version == other.version
    }

    /// Applies a change, or refuses it and changes nothing but the refusal count.
    ///
    /// On success the plan is in `out[..plan_len]`: first every transfer, then every open
    /// handoff, each ascending by flight handle, so the plan does not depend on the order of
    /// `flights`. The configuration and version are installed only after the plan is written;
    /// every refusal, including a short `out`, is decided before anything is written.
    ///
    /// Undo is an ordinary change whose target is the previous configuration (see
    /// [`Self::previous_assignment_at`]) and whose expected version is the current one; it
    /// makes a new version and a new audit record. No transfer is remembered, so undo does not
    /// restore earlier owners. It moves flights by where their control sector is now: a flight
    /// whose control sector moves is transferred back if its owner is the position that held the
    /// sector just before the undo, whether or not the first change moved it. A flight a
    /// controller has since handed to another position is not transferred, and is listed
    /// `OwnerNeedsAction` if its owner does not hold its control sector.
    pub fn change(
        &mut self,
        req: &Change<'_>,
        flights: &[FlightRecord],
        out: &mut [PlanItem],
    ) -> Result<Applied, Refusal> {
        match self.plan(req, flights, out) {
            Ok(a) => {
                self.counts.accepted = self.counts.accepted.saturating_add(1);
                Ok(a)
            }
            Err(r) => self.refuse(r),
        }
    }

    fn plan(
        &mut self,
        req: &Change<'_>,
        flights: &[FlightRecord],
        out: &mut [PlanItem],
    ) -> Result<Applied, Refusal> {
        if !self.configured {
            return Err(Refusal::NotConfigured);
        }
        if req.expected_version != self.version {
            return Err(Refusal::StaleVersion);
        }
        let next = self
            .version
            .checked_add(1)
            .ok_or(Refusal::VersionExhausted)?;
        let new_holder = self.resolve(req.target)?;
        if flights.len() > MAX_FLIGHTS {
            return Err(Refusal::TooManyFlights);
        }
        let mut held_after = [false; MAX_POSITIONS];
        for p in new_holder.iter().take(self.n_sectors) {
            if let Some(h) = held_after.get_mut(usize::from(*p)) {
                *h = true;
            }
        }
        let (sectors, positions) = match (
            self.sectors.get(..self.n_sectors),
            self.positions.get(..self.n_positions),
        ) {
            (Some(s), Some(p)) => (s, p),
            _ => return Err(Refusal::NotConfigured),
        };
        let view = View {
            sectors,
            positions,
            old_holder: &self.holder,
            new_holder: &new_holder,
            held_after: &held_after,
        };

        let mut order = [0u16; MAX_FLIGHTS];
        let (ids, duplicate) = sorted_handles(&mut order, flights)?;
        let (transfers, listed) = tally(&view, flights)?;
        if duplicate {
            return Err(Refusal::DuplicateFlight);
        }
        let plan_len = transfers.saturating_add(listed);
        if out.len() < plan_len {
            return Err(Refusal::OutputTooShort);
        }

        // Nothing below can refuse.
        let (retained, needs_action, owner_flags) = write_plan(&view, flights, ids, out);
        let mut audit = AuditRecord {
            version_before: self.version,
            version_after: next,
            principal: req.principal,
            time_ns: req.time_ns,
            moved: [SectorMove {
                sector: [0; 8],
                from: [0; 8],
                to: [0; 8],
            }; MAX_SECTORS],
            moved_len: 0,
            transfers: u32::try_from(transfers).unwrap_or(u32::MAX),
            owners_needing_action: owner_flags,
            handoffs_retained: retained,
            handoffs_needs_action: needs_action,
        };
        note_moves(&view, &mut audit);

        self.previous = self.holder;
        self.has_previous = true;
        self.holder = new_holder;
        self.version = next;
        Ok(Applied { plan_len, audit })
    }
}

/// The indices of `flights` in ascending handle order, and whether two flights share a handle.
fn sorted_handles<'a>(
    order: &'a mut [u16; MAX_FLIGHTS],
    flights: &[FlightRecord],
) -> Result<(&'a [u16], bool), Refusal> {
    let ids = order
        .get_mut(..flights.len())
        .ok_or(Refusal::TooManyFlights)?;
    for (k, slot) in ids.iter_mut().enumerate() {
        *slot = u16::try_from(k).unwrap_or(0);
    }
    let handle = |i: &u16| flights.get(usize::from(*i)).map_or(0, |f| f.flight);
    ids.sort_unstable_by_key(handle);
    let duplicate = ids.windows(2).any(|w| match w {
        [a, b] => handle(a) == handle(b),
        _ => false,
    });
    Ok((ids, duplicate))
}

/// How many transfers and how many other items the plan holds, or the flight fault. Every
/// flight is looked at before a fault is chosen, so the choice does not depend on their order.
fn tally(view: &View<'_>, flights: &[FlightRecord]) -> Result<(usize, usize), Refusal> {
    let (mut bad_sector, mut bad_handoff_sector, mut bad_position) = (false, false, false);
    let (mut transfers, mut listed) = (0usize, 0usize);
    for rec in flights {
        match decide(view, rec) {
            Ok(Decision::Keep) => {}
            Ok(Decision::Transfer { .. }) => transfers = transfers.saturating_add(1),
            Ok(Decision::Handoff { .. }) => listed = listed.saturating_add(1),
            Ok(Decision::OwnerFlag { .. }) => listed = listed.saturating_add(1),
            Err(Refusal::UnknownFlightSector) => bad_sector = true,
            Err(Refusal::UnknownHandoffSector) => bad_handoff_sector = true,
            Err(_) => bad_position = true,
        }
    }
    if bad_sector {
        return Err(Refusal::UnknownFlightSector);
    }
    if bad_handoff_sector {
        return Err(Refusal::UnknownHandoffSector);
    }
    if bad_position {
        return Err(Refusal::UnknownFlightPosition);
    }
    Ok((transfers, listed))
}

/// Writes the transfers, then the owner flags, then the open handoffs, each in handle order.
/// Returns how many handoffs were retained, how many needed action, and how many owner flags
/// were written. `out` is long enough.
fn write_plan(
    view: &View<'_>,
    flights: &[FlightRecord],
    ids: &[u16],
    out: &mut [PlanItem],
) -> (u32, u32, u32) {
    let (mut retained, mut needs_action, mut owner_flags) = (0u32, 0u32, 0u32);
    let mut k = 0usize;
    for kind in 0u8..3 {
        for i in ids {
            let Some(rec) = flights.get(usize::from(*i)) else {
                continue;
            };
            let item = match decide(view, rec) {
                Ok(Decision::Transfer { from, to, reason }) if kind == 0 => PlanItem::Transfer {
                    flight: rec.flight,
                    from,
                    to,
                    reason,
                },
                Ok(Decision::OwnerFlag { owner, reason }) if kind == 1 => {
                    owner_flags = owner_flags.saturating_add(1);
                    PlanItem::OwnerNeedsAction {
                        flight: rec.flight,
                        owner,
                        reason,
                    }
                }
                Ok(Decision::Handoff {
                    from,
                    to,
                    flag,
                    receiving,
                    sending,
                }) if kind == 2 => {
                    match flag {
                        HandoffFlag::Retained => retained = retained.saturating_add(1),
                        HandoffFlag::NeedsAction => needs_action = needs_action.saturating_add(1),
                    }
                    PlanItem::Handoff {
                        flight: rec.flight,
                        from,
                        to,
                        flag,
                        sending,
                        receiving,
                    }
                }
                _ => continue,
            };
            if let Some(slot) = out.get_mut(k) {
                *slot = item;
            }
            k = k.saturating_add(1);
        }
    }
    (retained, needs_action, owner_flags)
}

/// Lists the sectors whose position changes, ascending by sector.
fn note_moves(view: &View<'_>, audit: &mut AuditRecord) {
    for (s, sector) in view.sectors.iter().enumerate() {
        let old = usize::from(view.old_holder.get(s).copied().unwrap_or(0));
        let new = usize::from(view.new_holder.get(s).copied().unwrap_or(0));
        if old == new {
            continue;
        }
        let entry = (
            view.positions.get(old),
            view.positions.get(new),
            audit.moved.get_mut(audit.moved_len),
        );
        if let (Some(from), Some(to), Some(slot)) = entry {
            *slot = SectorMove {
                sector: *sector,
                from: *from,
                to: *to,
            };
            audit.moved_len = audit.moved_len.saturating_add(1);
        }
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

    fn base() -> SectorPlan {
        let mut p = SectorPlan::new(7);
        p.add_sector(*b"S1\0\0\0\0\0\0").unwrap();
        p.add_sector(*b"S2\0\0\0\0\0\0").unwrap();
        p.add_position(*b"P1\0\0\0\0\0\0").unwrap();
        p.add_position(*b"P2\0\0\0\0\0\0").unwrap();
        p
    }

    // REQ: OA-FLT-049
    #[test]
    fn insert_sorted_refuses_a_full_array_and_a_position_past_the_end() {
        let mut arr = [[0u8; 8]; 2];
        assert!(!insert_sorted(&mut arr, 2, 0, [9; 8]));
        assert!(!insert_sorted(&mut arr, 2, 2, [9; 8]));
        assert_eq!(arr, [[0u8; 8]; 2]);
        assert!(!insert_sorted(&mut arr, 1, 2, [9; 8]));
        assert_eq!(arr, [[0u8; 8]; 2]);
        assert!(insert_sorted(&mut arr, 1, 1, [9; 8]));
        assert_eq!(arr[1], [9; 8]);
    }

    // REQ: OA-FLT-049
    #[test]
    fn same_state_compares_every_field_but_the_counts() {
        let a = base();
        assert!(a.same_state(&a.clone()));
        let mut c = a.clone();
        c.counts.note(Refusal::NotConfigured);
        assert!(a.same_state(&c));
        let mut c = a.clone();
        c.sectors[0][7] = 1;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.n_sectors = 1;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.positions[0][7] = 1;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.n_positions = 1;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.holder[0] = 1;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.previous[0] = 1;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.has_previous = true;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.configured = true;
        assert!(!a.same_state(&c));
        let mut c = a.clone();
        c.version = 8;
        assert!(!a.same_state(&c));
    }
}
