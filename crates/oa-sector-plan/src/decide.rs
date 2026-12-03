//! What one change does to one flight. Pure: the same inputs give the same answer.

use crate::{
    FlightRecord, HandoffFlag, HandoffReason, Owner, PositionId, Refusal, TransferReason,
    MAX_POSITIONS, MAX_SECTORS,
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
    Handoff {
        from: PositionId,
        to: PositionId,
        flag: HandoffFlag,
        reason: HandoffReason,
    },
}

fn position_ix(v: &View<'_>, id: &PositionId) -> Result<usize, Refusal> {
    v.positions
        .binary_search(id)
        .map_err(|_| Refusal::UnknownFlightPosition)
}

/// What the change does to `rec`. An unregistered sector or position is a refusal.
///
/// * No owner: kept.
/// * An owner position: transferred to the sector's new position when the sector moved and the
///   owner was the position that held it; kept otherwise.
/// * An open handoff: never changed, flagged. `NeedsAction` when the receiving position holds no
///   sector after the change, or the sector moved to a position other than the receiver;
///   `Retained` otherwise.
pub(crate) fn decide(v: &View<'_>, rec: &FlightRecord) -> Result<Decision, Refusal> {
    let s = v
        .sectors
        .binary_search(&rec.sector)
        .map_err(|_| Refusal::UnknownFlightSector)?;
    let old = usize::from(v.old_holder.get(s).copied().unwrap_or(0));
    let new = usize::from(v.new_holder.get(s).copied().unwrap_or(0));
    match rec.owner {
        Owner::None => Ok(Decision::Keep),
        Owner::Position(p) => {
            let p_ix = position_ix(v, &p)?;
            if old != new && p_ix == old {
                let to = v.positions.get(new).copied().unwrap_or([0; 8]);
                Ok(Decision::Transfer {
                    from: p,
                    to,
                    reason: TransferReason::SectorMoved,
                })
            } else {
                Ok(Decision::Keep)
            }
        }
        Owner::Handoff { from, to } => {
            position_ix(v, &from)?;
            let to_ix = position_ix(v, &to)?;
            let (flag, reason) = if !v.held_after.get(to_ix).copied().unwrap_or(false) {
                (
                    HandoffFlag::NeedsAction,
                    HandoffReason::ReceiverHoldsNoSector,
                )
            } else if old == new {
                (HandoffFlag::Retained, HandoffReason::SectorUnchanged)
            } else if to_ix == new {
                (HandoffFlag::Retained, HandoffReason::ReceiverHoldsSector)
            } else {
                (HandoffFlag::NeedsAction, HandoffReason::SectorMoved)
            };
            Ok(Decision::Handoff {
                from,
                to,
                flag,
                reason,
            })
        }
    }
}
