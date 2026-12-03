//! Shared builders, a seeded generator and a reference model written with std collections and
//! the plainest loops, independent of the crate's tables.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{BTreeMap, BTreeSet};

use oa_sector_plan::*;

pub fn sid(n: u32) -> SectorId {
    let b = n.to_be_bytes();
    [b'S', b'E', b'C', 1, b[0], b[1], b[2], b[3]]
}

pub fn pid(n: u32) -> PositionId {
    let b = n.to_be_bytes();
    [b'Z', b'A', b'U', 1, b[0], b[1], b[2], b[3]]
}

pub fn asg(s: u32, p: u32) -> Assignment {
    Assignment {
        sector: sid(s),
        position: pid(p),
    }
}

pub fn fl(flight: u64, s: u32, owner: Owner) -> FlightRecord {
    FlightRecord {
        flight,
        sector: sid(s),
        owner,
    }
}

pub fn own(p: u32) -> Owner {
    Owner::Position(pid(p))
}

pub fn ho(from: u32, to: u32, to_sector: u32) -> Owner {
    Owner::Handoff {
        from: pid(from),
        to: pid(to),
        to_sector: sid(to_sector),
    }
}

pub fn req(target: &[Assignment], version: u64) -> Change<'_> {
    Change {
        target,
        expected_version: version,
        principal: 7,
        time_ns: 1_000,
    }
}

/// A plan with sectors `0..ns`, positions `0..np` and sector `s` at position `s % np`, at
/// version 10.
pub fn plan_of(ns: u32, np: u32) -> SectorPlan {
    let mut p = SectorPlan::new(10);
    for s in 0..ns {
        p.add_sector(sid(s)).unwrap();
    }
    for q in 0..np {
        p.add_position(pid(q)).unwrap();
    }
    let init: Vec<Assignment> = (0..ns).map(|s| asg(s, s % np)).collect();
    p.configure(&init).unwrap();
    p
}

pub fn blank(n: usize) -> Vec<PlanItem> {
    vec![PlanItem::BLANK; n]
}

/// A marker that no plan writes, to see that a refused call left the slice alone.
pub const SENTINEL: PlanItem = PlanItem::Transfer {
    flight: u64::MAX,
    from: [9; 8],
    to: [9; 8],
    reason: TransferReason::SectorMoved,
};

pub fn config_of(p: &SectorPlan) -> Vec<Assignment> {
    (0..p.sector_count())
        .map(|i| p.assignment_at(i).unwrap())
        .collect()
}

pub fn previous_of(p: &SectorPlan) -> Option<Vec<Assignment>> {
    p.previous_assignment_at(0)?;
    Some(
        (0..p.sector_count())
            .map(|i| p.previous_assignment_at(i).unwrap())
            .collect(),
    )
}

/// Applies one plan item to a flight list the way a caller would.
pub fn apply(flights: &mut [FlightRecord], items: &[PlanItem]) {
    for item in items {
        if let PlanItem::Transfer {
            flight, from, to, ..
        } = item
        {
            let f = flights.iter_mut().find(|f| f.flight == *flight).unwrap();
            assert_eq!(f.owner, Owner::Position(*from), "transfer names its owner");
            f.owner = Owner::Position(*to);
        }
    }
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    pub fn pct(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// The reference model: what the specification says, with maps and sets.
#[derive(Clone)]
pub struct Model {
    pub sectors: BTreeSet<SectorId>,
    pub positions: BTreeSet<PositionId>,
    pub config: BTreeMap<SectorId, PositionId>,
    pub prev: Option<BTreeMap<SectorId, PositionId>>,
    pub version: u64,
}

impl Model {
    /// What a change should do; commits to the model on success.
    pub fn change(
        &mut self,
        target: &[Assignment],
        expected: u64,
        flights: &[FlightRecord],
        out_len: usize,
    ) -> Result<Vec<PlanItem>, Refusal> {
        if expected != self.version {
            return Err(Refusal::StaleVersion);
        }
        if self.version == u64::MAX {
            return Err(Refusal::VersionExhausted);
        }
        if target.len() > MAX_SECTORS {
            return Err(Refusal::TargetTooLong);
        }
        if target.iter().any(|a| !self.sectors.contains(&a.sector)) {
            return Err(Refusal::UnknownSector);
        }
        if target.iter().any(|a| !self.positions.contains(&a.position)) {
            return Err(Refusal::UnknownPosition);
        }
        let mut times: BTreeMap<SectorId, usize> = BTreeMap::new();
        for a in target {
            *times.entry(a.sector).or_insert(0) += 1;
        }
        if times.values().any(|n| *n > 1) {
            return Err(Refusal::SectorAssignedTwice);
        }
        if self.sectors.iter().any(|s| !times.contains_key(s)) {
            return Err(Refusal::SectorUnassigned);
        }
        if flights.len() > MAX_FLIGHTS {
            return Err(Refusal::TooManyFlights);
        }
        if flights.iter().any(|f| !self.sectors.contains(&f.sector)) {
            return Err(Refusal::UnknownFlightSector);
        }
        let bad_to_sector = flights.iter().any(|f| match f.owner {
            Owner::Handoff { to_sector, .. } => !self.sectors.contains(&to_sector),
            _ => false,
        });
        if bad_to_sector {
            return Err(Refusal::UnknownHandoffSector);
        }
        let known = |p: &PositionId| self.positions.contains(p);
        let bad_pos = flights.iter().any(|f| match f.owner {
            Owner::None => false,
            Owner::Position(p) => !known(&p),
            Owner::Handoff { from, to, .. } => !known(&from) || !known(&to),
        });
        if bad_pos {
            return Err(Refusal::UnknownFlightPosition);
        }
        let handles: BTreeSet<u64> = flights.iter().map(|f| f.flight).collect();
        if handles.len() != flights.len() {
            return Err(Refusal::DuplicateFlight);
        }
        let new: BTreeMap<SectorId, PositionId> =
            target.iter().map(|a| (a.sector, a.position)).collect();
        let holds_any = |p: &PositionId| new.values().any(|v| v == p);
        let (mut transfers, mut flags, mut handoffs) = (Vec::new(), Vec::new(), Vec::new());
        for f in flights {
            let old_h = self.config[&f.sector];
            let new_h = new[&f.sector];
            match f.owner {
                Owner::None => {}
                Owner::Position(p) => {
                    if p == old_h && old_h != new_h {
                        transfers.push(PlanItem::Transfer {
                            flight: f.flight,
                            from: p,
                            to: new_h,
                            reason: TransferReason::SectorMoved,
                        });
                    } else if !holds_any(&p) {
                        flags.push(PlanItem::OwnerNeedsAction {
                            flight: f.flight,
                            owner: p,
                            reason: OwnerReason::OwnerHoldsNoSector,
                        });
                    } else if p != new_h {
                        flags.push(PlanItem::OwnerNeedsAction {
                            flight: f.flight,
                            owner: p,
                            reason: OwnerReason::OwnerDoesNotHoldSector,
                        });
                    }
                }
                Owner::Handoff {
                    from,
                    to,
                    to_sector,
                } => {
                    let sending = if new_h == from {
                        Sending::Holds
                    } else if old_h == from {
                        Sending::SendingSectorMoved { new_holder: new_h }
                    } else {
                        Sending::SenderDoesNotHoldSector { holder: new_h }
                    };
                    let t_new = new[&to_sector];
                    let receiving = if t_new == to {
                        Receiving::Holds
                    } else if !holds_any(&to) {
                        Receiving::ReceiverHoldsNoSector
                    } else {
                        Receiving::ReceivingSectorMoved { new_holder: t_new }
                    };
                    let flag = if sending == Sending::Holds && receiving == Receiving::Holds {
                        HandoffFlag::Retained
                    } else {
                        HandoffFlag::NeedsAction
                    };
                    handoffs.push(PlanItem::Handoff {
                        flight: f.flight,
                        from,
                        to,
                        flag,
                        sending,
                        receiving,
                    });
                }
            }
        }
        let key = |i: &PlanItem| match i {
            PlanItem::Transfer { flight, .. }
            | PlanItem::OwnerNeedsAction { flight, .. }
            | PlanItem::Handoff { flight, .. } => *flight,
        };
        transfers.sort_by_key(key);
        flags.sort_by_key(key);
        handoffs.sort_by_key(key);
        transfers.extend(flags);
        transfers.extend(handoffs);
        if transfers.len() > out_len {
            return Err(Refusal::OutputTooShort);
        }
        self.prev = Some(std::mem::replace(&mut self.config, new));
        self.version += 1;
        Ok(transfers)
    }

    /// Whether the plan under test agrees with the model's configuration and version.
    pub fn agrees(&self, p: &SectorPlan) -> bool {
        let cfg: Vec<Assignment> = self
            .config
            .iter()
            .map(|(s, q)| Assignment {
                sector: *s,
                position: *q,
            })
            .collect();
        let prev = self.prev.as_ref().map(|m| {
            m.iter()
                .map(|(s, q)| Assignment {
                    sector: *s,
                    position: *q,
                })
                .collect::<Vec<_>>()
        });
        config_of(p) == cfg
            && previous_of(p) == prev
            && p.version() == self.version
            && p.sector_count() == self.sectors.len()
            && p.position_count() == self.positions.len()
    }
}

pub fn model_of(p: &SectorPlan, ns: u32, np: u32) -> Model {
    Model {
        sectors: (0..ns).map(sid).collect(),
        positions: (0..np).map(pid).collect(),
        config: config_of(p)
            .into_iter()
            .map(|a| (a.sector, a.position))
            .collect(),
        prev: None,
        version: p.version(),
    }
}

/// The flight of a plan item.
pub fn item_flight(i: &PlanItem) -> u64 {
    match i {
        PlanItem::Transfer { flight, .. }
        | PlanItem::OwnerNeedsAction { flight, .. }
        | PlanItem::Handoff { flight, .. } => *flight,
    }
}

/// The property of the plan: after the transfers are applied (`after`), every owned flight has
/// an owner that holds its control sector in `config`, or is listed as needing action; every open
/// handoff has a sender that holds the control sector and a receiver that holds `to_sector`, or
/// is listed `NeedsAction`. Every flight is listed at most once, and an unowned flight never.
pub fn assert_covered(after: &[FlightRecord], items: &[PlanItem], config: &[Assignment]) {
    let holder = |s: &SectorId| config.iter().find(|a| a.sector == *s).unwrap().position;
    let mut seen = BTreeSet::new();
    for i in items {
        assert!(seen.insert(item_flight(i)), "flight listed twice");
    }
    for f in after {
        let item = items.iter().find(|i| item_flight(i) == f.flight);
        match f.owner {
            Owner::None => assert!(item.is_none(), "unowned flight listed"),
            Owner::Position(p) => {
                let holds = holder(&f.sector) == p;
                match item {
                    Some(PlanItem::OwnerNeedsAction { owner, .. }) => {
                        assert_eq!(*owner, p);
                        assert!(!holds, "flag on an owner that holds the sector");
                    }
                    Some(PlanItem::Transfer { to, .. }) => {
                        assert_eq!(*to, p, "transfer not applied");
                        assert!(holds, "transferred to a position that does not hold it");
                    }
                    Some(other) => panic!("owned flight has {other:?}"),
                    None => assert!(
                        holds,
                        "owner {p:?} of {f:?} holds nothing and is not listed"
                    ),
                }
            }
            Owner::Handoff {
                from,
                to,
                to_sector,
            } => {
                let both = holder(&f.sector) == from && holder(&to_sector) == to;
                match item {
                    Some(PlanItem::Handoff { flag, .. }) => {
                        let want = if both {
                            HandoffFlag::Retained
                        } else {
                            HandoffFlag::NeedsAction
                        };
                        assert_eq!(*flag, want);
                    }
                    other => panic!("handoff not listed: {other:?}"),
                }
            }
        }
    }
}
