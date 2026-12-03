//! What one change does to one flight. Pure: the same inputs give the same answer.

use crate::{
    FlightRecord, HandoffFlag, Owner, OwnerReason, PositionId, Receiving, Refusal, Sending,
    TransferReason, MAX_POSITIONS, MAX_SECTORS,
};

/// The registered tables and the two configurations a decision compares.
// A7.2: per-call temporary, size guard waived
pub(crate) struct View<'a> {
    pub sectors: &'a [[u8; 8]],
    pub positions: &'a [[u8; 8]],
    pub old_holder: &'a [u8; MAX_SECTORS],
    pub new_holder: &'a [u8; MAX_SECTORS],
    /// Whether each position holds at least one sector after the change.
    pub held_after: &'a [bool; MAX_POSITIONS],
}

/// The outcome for one flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Keep,
    Transfer {
        from: PositionId,
        to: PositionId,
        reason: TransferReason,
    },
    OwnerFlag {
        owner: PositionId,
        reason: OwnerReason,
    },
    Handoff {
        from: PositionId,
        to: PositionId,
        flag: HandoffFlag,
        receiving: Receiving,
        sending: Sending,
    },
}

fn position_ix(v: &View<'_>, id: &PositionId) -> Result<usize, Refusal> {
    v.positions
        .binary_search(id)
        .map_err(|_| Refusal::UnknownFlightPosition)
}

fn position_id(v: &View<'_>, ix: usize) -> PositionId {
    v.positions.get(ix).copied().unwrap_or([0; 8])
}

fn holder_ix(table: &[u8; MAX_SECTORS], sector: usize) -> usize {
    usize::from(table.get(sector).copied().unwrap_or(0))
}

/// What the change does to `rec`. An unregistered sector or position is a refusal. `rec.sector`
/// is the control sector, the one the owner took the flight for.
///
/// * No owner: kept, never listed.
/// * An owner position: transferred to the control sector's new holder when it held the sector
///   and no longer does. Otherwise, if it holds no sector at all, flagged
///   `OwnerHoldsNoSector`; else if it does not hold the control sector, flagged
///   `OwnerDoesNotHoldSector`; else kept.
/// * An open handoff: never changed. The sending side is checked against the control sector and
///   the receiving side against `to_sector`; anything but both holding is `NeedsAction`.
pub(crate) fn decide(v: &View<'_>, rec: &FlightRecord) -> Result<Decision, Refusal> {
    let s = v
        .sectors
        .binary_search(&rec.sector)
        .map_err(|_| Refusal::UnknownFlightSector)?;
    let old = holder_ix(v.old_holder, s);
    let new = holder_ix(v.new_holder, s);
    match rec.owner {
        Owner::None => Ok(Decision::Keep),
        Owner::Position(p) => {
            let p_ix = position_ix(v, &p)?;
            if p_ix == old && old != new {
                Ok(Decision::Transfer {
                    from: p,
                    to: position_id(v, new),
                    reason: TransferReason::SectorMoved,
                })
            } else if !v.held_after.get(p_ix).copied().unwrap_or(false) {
                Ok(Decision::OwnerFlag {
                    owner: p,
                    reason: OwnerReason::OwnerHoldsNoSector,
                })
            } else if p_ix != new {
                Ok(Decision::OwnerFlag {
                    owner: p,
                    reason: OwnerReason::OwnerDoesNotHoldSector,
                })
            } else {
                Ok(Decision::Keep)
            }
        }
        Owner::Handoff {
            from,
            to,
            to_sector,
        } => {
            let t = v
                .sectors
                .binary_search(&to_sector)
                .map_err(|_| Refusal::UnknownHandoffSector)?;
            let from_ix = position_ix(v, &from)?;
            let to_ix = position_ix(v, &to)?;
            let sending = if from_ix == new {
                Sending::Holds
            } else if from_ix == old {
                Sending::SendingSectorMoved {
                    new_holder: position_id(v, new),
                }
            } else {
                Sending::SenderDoesNotHoldSector {
                    holder: position_id(v, new),
                }
            };
            let t_new = holder_ix(v.new_holder, t);
            let receiving = if to_ix == t_new {
                Receiving::Holds
            } else if !v.held_after.get(to_ix).copied().unwrap_or(false) {
                Receiving::ReceiverHoldsNoSector
            } else {
                Receiving::ReceivingSectorMoved {
                    new_holder: position_id(v, t_new),
                }
            };
            let flag = if sending == Sending::Holds && receiving == Receiving::Holds {
                HandoffFlag::Retained
            } else {
                HandoffFlag::NeedsAction
            };
            Ok(Decision::Handoff {
                from,
                to,
                flag,
                receiving,
                sending,
            })
        }
    }
}
