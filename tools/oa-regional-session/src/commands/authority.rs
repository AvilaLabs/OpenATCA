//! What a position's entry does, and whether it may make it (shell, OA-FLT-094): each entry is
//! held to the sector it acts for, here and nowhere else.

use super::{is_pointout, named, unit};
use crate::flight::SharedFlightView;
use crate::input::{FlightOperation, HandoffOperation};
use crate::positions::{held_as, written, Positions};
use oa_display::interaction::Intent;
use oa_flight::{PoSubject, PoTransition, PointOutBook};

pub(super) const NO_AUTHORITY: &str = "operator unit has no authority for this request";
/// Why a session with a sector config takes no entry on what is stated under another sector.
const NOT_OUR_SECTOR: &str = "the flight's sector is none of this session's; coordinate by voice";

/// A point-out entry that the book took, held until its audit record is on the chain: the book it
/// leaves. The book in the driver is unchanged until then, so no record means no entry.
pub(super) struct PointOutPlan {
    pub(super) book: PointOutBook,
}

/// What an entry that passed the checks will do.
pub(super) enum Planned {
    Flight(FlightOperation),
    PointOut(Box<PointOutPlan>),
}

pub(super) fn subject_of(view: &SharedFlightView) -> PoSubject {
    PoSubject {
        gufi: view.gufi,
        address: view.address,
        centre: view.centre,
        plan_id: view.plan_id,
    }
}

/// The sector that has the open point-out of the flight to the sector `to`, where `actor_unit`
/// holds it.
pub(super) fn open_from(
    book: &PointOutBook,
    subject: &PoSubject,
    actor_unit: u32,
    to: [u8; 8],
    positions: Positions<'_>,
) -> Option<[u8; 8]> {
    oa_flight::po_open(book)
        .find(|open| {
            open.subject == *subject
                && written(open.to) == written(to)
                && positions.holds(actor_unit, open.from)
        })
        .map(|open| open.from)
}

/// The point-out entry `intent` of position `actor_unit` on the flight of `view`, tried on a copy
/// of `book`. The owner asks, the sector asked answers, the owner cancels; the core refuses the
/// rest in its own words. Returns the plan and the sector acted for.
pub(super) fn plan_pointout(
    book: &PointOutBook,
    intent: Intent,
    actor_unit: u32,
    positions: Positions<'_>,
    view: &SharedFlightView,
    now_ms: i64,
) -> Result<(PointOutPlan, [u8; 8]), String> {
    let actor = unit(positions, actor_unit)?;
    let subject = subject_of(view);
    let mut next = book.clone();
    let (done, sector): (Result<PoTransition, oa_flight::PoRefusal>, _) = match intent {
        Intent::RequestPointOut(to) => {
            // The owner is what authorises a request; a last-known owner is no answer.
            if view.in_doubt(oa_flight::DOUBT_OWNER) {
                return Err("owner in doubt; REPORT TO TECHNICIAN".into());
            }
            let owner = acting_for(positions, actor_unit, view.owner_unit)?;
            let to = held_as(named(positions, to)?, owner);
            let state = view.handoff_state;
            let done = oa_flight::po_request_during(&mut next, subject, owner, to, state, now_ms);
            (done, owner)
        }
        Intent::ApprovePointOut(by) | Intent::RefusePointOut(by) if by == actor_unit => {
            // The sector asked that this position holds; with none, the core says none is open.
            let asked = oa_flight::po_open(book)
                .find(|o| o.subject == subject && positions.holds(actor_unit, o.to))
                .map_or(actor, |o| o.to);
            answer_guard(book, &subject, &asked, view)?;
            let done = if matches!(intent, Intent::ApprovePointOut(_)) {
                oa_flight::po_approve(&mut next, &subject, &asked, now_ms)
            } else {
                oa_flight::po_refuse(&mut next, &subject, &asked, now_ms)
            };
            (done, asked)
        }
        Intent::CancelPointOut(to) => {
            let to = named(positions, to)?;
            let from = open_from(book, &subject, actor_unit, to, positions).unwrap_or(actor);
            let to = held_as(to, from);
            let done = oa_flight::po_cancel(&mut next, &subject, &from, &to, now_ms);
            (done, from)
        }
        _ => return Err(NO_AUTHORITY.into()),
    };
    done.map_err(|why| why.message().to_owned())?;
    Ok((PointOutPlan { book: next }, sector))
}

/// An answer is taken only on what the flight is now: the owner is known, and is the position that
/// asked, and the handoff state is the one it was asked in. A point-out for which that is not so
/// has ended for the sweep that follows, and is answered as one that is not open.
fn answer_guard(
    book: &PointOutBook,
    subject: &PoSubject,
    actor: &[u8; 8],
    view: &SharedFlightView,
) -> Result<(), String> {
    let Some(open) = oa_flight::po_open(book).find(|o| o.subject == *subject && o.to == *actor)
    else {
        return Ok(()); // the core says there is none
    };
    if view.in_doubt(oa_flight::DOUBT_OWNER) {
        return Err("owner in doubt; REPORT TO TECHNICIAN".into());
    }
    if open.from != view.owner_unit || open.handoff != view.handoff_state {
        return Err(oa_flight::PoRefusal::NoneOpen.message().to_owned());
    }
    Ok(())
}

/// The sector `actor_unit` acts for on what is stated under `stated`, or why it may not: it holds
/// the sector. With no sector config that is the position named there.
fn acting_for(
    positions: Positions<'_>,
    actor_unit: u32,
    stated: [u8; 8],
) -> Result<[u8; 8], String> {
    if positions.holds(actor_unit, stated) {
        Ok(stated)
    } else if positions.sectors.is_some() && !positions.is_ours(stated) {
        Err(NOT_OUR_SECTOR.into())
    } else {
        Err(NO_AUTHORITY.into())
    }
}

/// The flight operation for `intent` if position `actor_unit` holds the authority it needs, and
/// the sector it acts for. Ownership stays with sectors: what is written is the sector's.
pub(super) fn operation_for(
    intent: Intent,
    actor_unit: u32,
    positions: Positions<'_>,
    view: &SharedFlightView,
) -> Result<(FlightOperation, [u8; 8]), String> {
    let owner = || {
        // A position of a sector config acts on no owner the source has since doubted.
        if positions.sectors.is_some() && view.in_doubt(oa_flight::DOUBT_OWNER) {
            return Err("owner in doubt; REPORT TO TECHNICIAN".to_owned());
        }
        acting_for(positions, actor_unit, view.owner_unit)
    };
    let offered = || acting_for(positions, actor_unit, view.handoff_to);
    let handoff = |operation, unit| FlightOperation::Handoff { operation, unit };
    Ok(match intent {
        Intent::SetAssignedAltitude(altitude_ft) => {
            (FlightOperation::AssignAltitude { altitude_ft }, owner()?)
        }
        Intent::ClearAssignedAltitude => (FlightOperation::ClearAssignedAltitude, owner()?),
        Intent::SetInterimAltitude(altitude_ft) => (
            FlightOperation::SetInterimAltitude {
                altitude_ft: Some(altitude_ft),
            },
            owner()?,
        ),
        Intent::ClearInterimAltitude => (
            FlightOperation::SetInterimAltitude { altitude_ft: None },
            owner()?,
        ),
        Intent::OfferHandoff(to) => {
            let from = owner()?;
            let to = held_as(named(positions, to)?, from);
            if written(to) == written(from) {
                return Err(NO_AUTHORITY.into());
            }
            (handoff(HandoffOperation::Offer, to), from)
        }
        Intent::AcceptHandoff(by) if by == actor_unit => {
            let to = offered()?;
            (handoff(HandoffOperation::Accept, to), to)
        }
        Intent::TakeHandoff(by) if by == actor_unit => {
            let to = offered()?;
            (handoff(HandoffOperation::Take, to), to)
        }
        Intent::CancelHandoff(by) if by == actor_unit => {
            let from = owner()?;
            (handoff(HandoffOperation::Fail, from), from)
        }
        _ => return Err(NO_AUTHORITY.into()),
    })
}

/// What the entry `intent` of position `actor_unit` will do, and the sector it acts for.
pub(super) fn planned_for(
    book: &PointOutBook,
    intent: Intent,
    actor_unit: u32,
    positions: Positions<'_>,
    view: &SharedFlightView,
    cutoff_ms: i64,
) -> Result<(Planned, [u8; 8]), String> {
    if is_pointout(intent) {
        plan_pointout(book, intent, actor_unit, positions, view, cutoff_ms)
            .map(|(plan, sector)| (Planned::PointOut(Box::new(plan)), sector))
    } else {
        operation_for(intent, actor_unit, positions, view)
            .map(|(operation, sector)| (Planned::Flight(operation), sector))
    }
}
