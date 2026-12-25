#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-sector-plan: the pure core of combining and splitting sectors (tracker row w4-18). Class:
//! core (RULESET B1, B7). A library: the operated console runs it (`oa-regional-session`,
//! OA-FLT-063); nothing here holds a flight or writes an audit record.
//!
//! * A fixed set of basic sectors and a fixed set of positions are registered, then one
//!   configuration is set: every sector is assigned to exactly one position. A position may hold
//!   no sector.
//! * [`SectorPlan::change`] takes a target configuration, the version the caller believes is
//!   current (compare and set), a principal and a time, and the flights the caller knows. It
//!   either refuses by name and changes nothing, or it writes a plan into the caller's slice,
//!   installs the target and returns the plan length and an [`AuditRecord`].
//! * The plan is the caller's to apply. This crate never holds a flight, never completes,
//!   cancels or re-addresses a handoff, and never writes the audit record anywhere.
//!
//! Identifiers have the form of the owner field of `oa-flight` (eight bytes: unit, sector); an
//! all-zero identifier is "not stated" there and is not accepted here.
//!
//! Only the writer of the state (OA-REG-152) allocates; nothing here reads a clock or a file, or
//! panics on any input. The capacities
//! below are our own limits, not FAA values.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

mod decide;
mod table;

pub use table::{sector_plan_decode, sector_plan_encode, SectorPlan};

/// The most basic sectors. Our own limit.
pub const MAX_SECTORS: usize = 128;
/// The most positions. Our own limit; a position index is held in a `u8`.
pub const MAX_POSITIONS: usize = 128;
/// The most flights one change examines. Our own limit. Work per change is at most
/// `MAX_FLIGHTS * log(MAX_FLIGHTS)` for the sort plus `MAX_FLIGHTS * (log(MAX_SECTORS) +
/// log(MAX_POSITIONS))` for the lookups, plus `MAX_SECTORS * log(MAX_SECTORS)` for the target.
pub const MAX_FLIGHTS: usize = 4096;

/// A basic sector, in the eight-byte form of `oa-flight`'s owner field.
pub type SectorId = [u8; 8];
/// A position a controller signs on to, in the same form.
pub type PositionId = [u8; 8];

/// One line of a configuration: the position that holds a sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Assignment {
    pub sector: SectorId,
    pub position: PositionId,
}

/// Who owns a flight. A flight in handoff is owned by `from` until the handoff ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub enum Owner {
    /// No owner. A flight with none stays without one.
    None,
    Position(PositionId),
    /// An open handoff from `from` to `to`, for the flight to enter `to_sector`, which `to` is
    /// expected to hold. `to_sector` must be registered.
    Handoff {
        from: PositionId,
        to: PositionId,
        to_sector: SectorId,
    },
}

/// One flight as the caller knows it. `flight` is the caller's handle for it and is unique in a
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct FlightRecord {
    pub flight: u64,
    /// The control sector: the sector whose control the flight is under, which is the sector the
    /// owner took it for. It is not necessarily the sector the aircraft is physically inside
    /// (a flight accepted early is still inside the neighbouring sector). The caller supplies it.
    pub sector: SectorId,
    pub owner: Owner,
}

/// A requested change of configuration.
#[derive(Debug, Clone, Copy)]
// A7.2: cold struct, size guard waived
pub struct Change<'a> {
    /// The new configuration, in any order.
    pub target: &'a [Assignment],
    /// The version the caller believes is current.
    pub expected_version: u64,
    pub principal: u64,
    pub time_ns: u64,
}

/// Why a flight's ownership moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferReason {
    /// The flight's sector moved from its owner to another position.
    SectorMoved,
}

/// What the caller must do about an open handoff. The library never touches the handoff itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffFlag {
    /// Both sides hold their sectors after the change.
    Retained,
    /// A controller must look at it: see the `sending` and `receiving` fields of the item.
    NeedsAction,
}

/// Why an owned flight, not in handoff and not transferred, needs a controller. Checked in this
/// order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerReason {
    /// The owner holds no sector at all after the change.
    OwnerHoldsNoSector,
    /// The owner never held the flight's control sector, and does not now.
    OwnerDoesNotHoldSector,
}

/// The receiving side of an open handoff, against `to_sector`. Checked in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receiving {
    /// The receiver holds `to_sector` after the change.
    Holds,
    /// The receiver holds no sector at all after the change.
    ReceiverHoldsNoSector,
    /// The receiver does not hold `to_sector`; `new_holder` does.
    ReceivingSectorMoved { new_holder: PositionId },
}

/// The sending side of an open handoff, against the control sector. Checked in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sending {
    /// The sender holds the control sector after the change.
    Holds,
    /// The sender held the control sector and the change moved it to `new_holder`.
    SendingSectorMoved { new_holder: PositionId },
    /// The sender never held the control sector; `holder` holds it after the change.
    SenderDoesNotHoldSector { holder: PositionId },
}

/// One line of a plan. A flight appears at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub enum PlanItem {
    /// The owner held the flight's control sector and no longer does.
    Transfer {
        flight: u64,
        from: PositionId,
        to: PositionId,
        reason: TransferReason,
    },
    /// An owned flight that is not transferred but whose owner does not hold its control
    /// sector. Always needs action; the owner is not changed.
    OwnerNeedsAction {
        flight: u64,
        owner: PositionId,
        reason: OwnerReason,
    },
    /// An open handoff, as it was and as it stays. `flag` is `NeedsAction` unless `sending` and
    /// `receiving` are both `Holds`; both facts are always given.
    Handoff {
        flight: u64,
        from: PositionId,
        to: PositionId,
        flag: HandoffFlag,
        sending: Sending,
        receiving: Receiving,
    },
}

impl PlanItem {
    /// An unused slot to fill a caller's output slice with. Only the first `plan_len` entries
    /// returned by [`SectorPlan::change`] mean anything.
    pub const BLANK: PlanItem = PlanItem::Transfer {
        flight: 0,
        from: [0; 8],
        to: [0; 8],
        reason: TransferReason::SectorMoved,
    };
}

/// A sector that changed position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct SectorMove {
    pub sector: SectorId,
    pub from: PositionId,
    pub to: PositionId,
}

/// What one accepted change did, as data. The caller writes it where it keeps audit records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct AuditRecord {
    pub version_before: u64,
    pub version_after: u64,
    pub principal: u64,
    pub time_ns: u64,
    /// The first `moved_len` entries: sectors whose position changed, ascending by sector.
    pub moved: [SectorMove; MAX_SECTORS],
    pub moved_len: usize,
    /// Transfers in the plan.
    pub transfers: u32,
    /// Owned flights listed `OwnerNeedsAction`.
    pub owners_needing_action: u32,
    /// Open handoffs flagged `Retained`.
    pub handoffs_retained: u32,
    /// Open handoffs flagged `NeedsAction`.
    pub handoffs_needs_action: u32,
}

/// The result of an accepted change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Applied {
    /// How many entries of the caller's slice were written: transfers first, then owner flags,
    /// then open handoffs, each ascending by flight.
    pub plan_len: usize,
    pub audit: AuditRecord,
}

/// The reason a call was refused. Each has its own count in [`Counts`]. A change is checked in
/// the order the variants are listed below, and the first that applies is the one returned; the
/// choice never depends on the order of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The change was made before [`SectorPlan::configure`].
    NotConfigured,
    /// The expected version is not the current one.
    StaleVersion,
    /// The current version is `u64::MAX`, so no later version exists.
    VersionExhausted,
    /// The target has more lines than [`MAX_SECTORS`].
    TargetTooLong,
    /// The target names a sector that is not registered.
    UnknownSector,
    /// The target names a position that is not registered.
    UnknownPosition,
    /// The target assigns one sector twice (even to the same position).
    SectorAssignedTwice,
    /// The target leaves a registered sector without a position.
    SectorUnassigned,
    /// More than [`MAX_FLIGHTS`] flights were given.
    TooManyFlights,
    /// A flight is in a sector that is not registered.
    UnknownFlightSector,
    /// A handoff's `to_sector` is not registered.
    UnknownHandoffSector,
    /// A flight's owner, or either end of its handoff, is a position that is not registered.
    UnknownFlightPosition,
    /// Two flight records carry the same handle.
    DuplicateFlight,
    /// The output slice is shorter than the plan. Nothing was written.
    OutputTooShort,
    /// Registration: the sector table already holds [`MAX_SECTORS`].
    SectorTableFull,
    /// Registration: the position table already holds [`MAX_POSITIONS`].
    PositionTableFull,
    /// Registration: the sector is already registered.
    DuplicateSector,
    /// Registration: the position is already registered.
    DuplicatePosition,
    /// Registration: the identifier is all zero (not stated).
    IdNotStated,
    /// Registration or configuration after the configuration was set.
    AlreadyConfigured,
}

/// The number of [`Refusal`] variants.
pub const REFUSAL_COUNT: usize = 20;

/// Every reason, in the order of [`Refusal`] and of [`Counts::refused`].
pub const REFUSALS: [Refusal; REFUSAL_COUNT] = [
    Refusal::NotConfigured,
    Refusal::StaleVersion,
    Refusal::VersionExhausted,
    Refusal::TargetTooLong,
    Refusal::UnknownSector,
    Refusal::UnknownPosition,
    Refusal::SectorAssignedTwice,
    Refusal::SectorUnassigned,
    Refusal::TooManyFlights,
    Refusal::UnknownFlightSector,
    Refusal::UnknownHandoffSector,
    Refusal::UnknownFlightPosition,
    Refusal::DuplicateFlight,
    Refusal::OutputTooShort,
    Refusal::SectorTableFull,
    Refusal::PositionTableFull,
    Refusal::DuplicateSector,
    Refusal::DuplicatePosition,
    Refusal::IdNotStated,
    Refusal::AlreadyConfigured,
];

impl Refusal {
    /// The slot of this reason in [`Counts::refused`].
    pub const fn index(self) -> usize {
        match self {
            Refusal::NotConfigured => 0,
            Refusal::StaleVersion => 1,
            Refusal::VersionExhausted => 2,
            Refusal::TargetTooLong => 3,
            Refusal::UnknownSector => 4,
            Refusal::UnknownPosition => 5,
            Refusal::SectorAssignedTwice => 6,
            Refusal::SectorUnassigned => 7,
            Refusal::TooManyFlights => 8,
            Refusal::UnknownFlightSector => 9,
            Refusal::UnknownHandoffSector => 10,
            Refusal::UnknownFlightPosition => 11,
            Refusal::DuplicateFlight => 12,
            Refusal::OutputTooShort => 13,
            Refusal::SectorTableFull => 14,
            Refusal::PositionTableFull => 15,
            Refusal::DuplicateSector => 16,
            Refusal::DuplicatePosition => 17,
            Refusal::IdNotStated => 18,
            Refusal::AlreadyConfigured => 19,
        }
    }
}

/// How many changes were accepted and how many calls were refused for each reason. Counts
/// saturate at `u64::MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Counts {
    pub accepted: u64,
    pub refused: [u64; REFUSAL_COUNT],
}

impl Counts {
    pub const ZERO: Counts = Counts {
        accepted: 0,
        refused: [0; REFUSAL_COUNT],
    };

    /// The count for one reason.
    pub fn refused(&self, reason: Refusal) -> u64 {
        self.refused.get(reason.index()).copied().unwrap_or(0)
    }

    pub(crate) fn note(&mut self, reason: Refusal) {
        if let Some(c) = self.refused.get_mut(reason.index()) {
            *c = c.saturating_add(1);
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REQ: OA-FLT-049
    #[test]
    fn counts_saturate_and_each_reason_has_its_own_slot() {
        let mut c = Counts::ZERO;
        c.refused[Refusal::StaleVersion.index()] = u64::MAX - 1;
        c.note(Refusal::StaleVersion);
        assert_eq!(c.refused(Refusal::StaleVersion), u64::MAX);
        c.note(Refusal::StaleVersion);
        assert_eq!(c.refused(Refusal::StaleVersion), u64::MAX);
        for r in REFUSALS {
            if r != Refusal::StaleVersion {
                assert_eq!(c.refused(r), 0);
            }
        }
        for r in REFUSALS {
            c.note(r);
        }
        assert_eq!(c.refused(Refusal::AlreadyConfigured), 1);
        assert_eq!(c.refused(Refusal::NotConfigured), 1);
    }
}
