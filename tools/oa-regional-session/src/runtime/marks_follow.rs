//! The marked emergencies brought up to each frame (OA-CA-097, OA-CA-099).

use super::{flight, mark_links, surveillance, Positions, RegionalRuntime};

/// Brings the marked emergencies up to the frame just made: their tracks, labels and handoffs.
pub(super) fn follow_emergencies(runtime: &mut RegionalRuntime, now_ns: i64) {
    if surveillance::surveillance_emergency_marks(&runtime.surveillance).is_empty() {
        return;
    }
    let links = mark_links(runtime, None);
    let (flights, centre) = (&runtime.flights, runtime.centre);
    let positions = Positions::new(&runtime.sectors, &runtime.signin);
    // Without a sector config the positions name no unit of the feed; the bridge names our
    // facility's (OA-CA-099).
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    let bridge = runtime.neighbours.as_deref().filter(|_| !marks.told_once());
    let local = |unit: [u8; 8]| {
        positions.is_ours(unit) || bridge.is_some_and(|held| held.bridge().is_own_unit(unit))
    };
    let closed = |gufi: u128| {
        !flight::flight_control_facts(flights, gufi, centre)
            .is_some_and(|f| matches!(f.plan_state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED))
    };
    let handoff = |gufi: u128, marked_by: [u8; 8]| {
        use crate::emergency_marks::Handoff;
        let Some(view) = flight::flight_view_for_gufi_quiet(flights, gufi, centre) else {
            return Handoff::Unknown;
        };
        let offered = matches!(
            view.handoff_state,
            oa_flight::HO_OFFERED | oa_flight::HO_ACCEPTED
        ) && view.handoff_to != [0; 8]
            && !local(view.handoff_to);
        if !offered {
            return match view.owner_unit {
                owner if local(owner) => Handoff::Kept(positions.speaker(owner)),
                owner if owner != [0; 8] => Handoff::Outside {
                    to: positions.written(owner),
                },
                _ => Handoff::Unknown,
            };
        }
        // The sending position: the one the handoff is from, else the owner, else the one that
        // marked the emergency.
        let sender = [view.handoff_from, view.owner_unit]
            .into_iter()
            .find(|u| *u != [0; 8] && local(*u))
            .map_or(marked_by, |unit| positions.speaker(unit));
        Handoff::Away {
            to: positions.written(view.handoff_to),
            sender,
        }
    };
    let called = |gufi: u128| {
        flight::flight_view_for_gufi_quiet(flights, gufi, centre)
            .map_or([0; 8], |view| view.callsign)
    };
    let marked = surveillance::MarkFlights {
        closed: &closed,
        handoff: &handoff,
        called: &called,
    };
    surveillance::surveillance_follow_emergencies(
        &mut runtime.surveillance,
        now_ns,
        links,
        &marked,
    );
}
