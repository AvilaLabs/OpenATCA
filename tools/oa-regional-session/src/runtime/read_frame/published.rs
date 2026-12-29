//! Which plan the session shows on which track: what the presentation interface gives as joined,
//! and the record a measuring run keeps of it and of what was drawn (row w5-03). Shell (B1, B3).

use oa_display::core::traffic::TrafficBlockDetail;
use oa_display_interface as dif;

use super::super::{flight_message_is_fresh, known_flight_receipt};
use super::{frame_links, RegionalRuntime, RuntimeFrameBuffers};
use crate::callsign::other_flight;
use crate::flight::{plan_gufi, SharedFlightView};
use crate::plan_join::NO_SLOT;
use crate::{flight, surveillance};

/// How the plan of `view` is joined to a track, and the track's key. By the address: only the
/// plan the session takes as that track's (the frame's corroborated plan); a plan whose address
/// names a track and is not that one is unconfirmed. Else by its assigned beacon code, with the
/// position check confirming it or not (yet). None joined has no key.
pub(crate) fn join_of(rt: &RegionalRuntime, view: &SharedFlightView) -> (u8, u32) {
    offer_of(rt, view).unwrap_or((dif::JOIN_NONE, 0))
}

/// The join the interface gives for the plan of `view` ([`join_of`]). `Err` is the track of an
/// unconfirmed code join that is not offered, the track saying another flight's callsign
/// (OA-FLT-097).
pub(crate) fn offer_of(rt: &RegionalRuntime, view: &SharedFlightView) -> Result<(u8, u32), u32> {
    let (kind, key) = joined_of(rt, view);
    let another = kind == dif::JOIN_CODE_UNCONFIRMED
        && surveillance::surveillance_held_callsign(&rt.surveillance, key)
            .is_some_and(|said| other_flight(&view.callsign, &said));
    if another {
        Err(key)
    } else {
        Ok((kind, key))
    }
}

/// How the session holds the plan of `view` to a track, offered or not.
fn joined_of(rt: &RegionalRuntime, view: &SharedFlightView) -> (u8, u32) {
    let Some(buffers) = rt.frame_buffers.as_ref() else {
        return (dif::JOIN_NONE, 0);
    };
    let named = (view.address != 0)
        .then(|| buffers.join.row(view.address))
        .flatten();
    if let Some(row) = named {
        let drawn =
            frame_links(buffers).any(|link| link.key == view.address && link.gufi == view.gufi);
        let by_address =
            row.by_address != NO_SLOT && plan_gufi(&rt.flights, row.by_address) == Some(view.gufi);
        let by_code = buffers
            .join
            .code_joins()
            .iter()
            .any(|join| join.gufi == view.gufi);
        if drawn && (by_address || !by_code) {
            return (dif::JOIN_ADDRESS, view.address);
        }
        let live = matches!(
            view.plan_state,
            oa_flight::ST_PROPOSED | oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
        );
        // A refused address (OA-FLT-095) leaves no plan claiming the track.
        if !drawn && live && row.address_claims > 0 {
            return (dif::JOIN_ADDRESS_UNCONFIRMED, view.address);
        }
    }
    match buffers
        .join
        .code_joins()
        .iter()
        .find(|join| join.gufi == view.gufi)
    {
        Some(join) => {
            let confirmed = buffers
                .confirm
                .find(join.key)
                .and_then(|(_, row)| row.judged)
                .is_some_and(|judged| judged.outcome.confirmed());
            let kind = if confirmed {
                dif::JOIN_CODE_CONFIRMED
            } else {
                dif::JOIN_CODE_UNCONFIRMED
            };
            (kind, join.key)
        }
        None => (dif::JOIN_NONE, 0),
    }
}

/// The place in [`crate::plan_join::STATED_KINDS`] of the plan of `view`, which states the address
/// of a track: drawn, or why not.
fn stated_as(rt: &RegionalRuntime, view: &SharedFlightView, now_ns: i64) -> Option<usize> {
    let buffers = rt.frame_buffers.as_ref()?;
    let row = buffers.join.row(view.address)?;
    if frame_links(buffers).any(|link| link.key == view.address && link.gufi == view.gufi) {
        return Some(0);
    }
    let held = surveillance::surveillance_held_callsign(&rt.surveillance, view.address);
    let received = known_flight_receipt(&rt.known_flights, view).ok().flatten();
    let drop_after_ns = surveillance::tracker_drop_after_ns(&rt.surveillance);
    Some(match held {
        Some(name) if name == [0; 8] => 1,
        Some(name) if !crate::callsign::says_flight(&name, &view.callsign) => 2,
        _ if !flight_message_is_fresh(received, now_ns, drop_after_ns) => 3,
        _ if flight::flight_plan_key_shared(&rt.flights, view.gufi) => 4,
        _ if row.open() => 5,
        _ => 6,
    })
}

/// The place in [`crate::plan_join::BLOCK_KINDS`] of the block of the flight of `view`, and the
/// track it is on: that of its drawn plan, else of its join (`joined`), else of its address.
fn block_of(
    rt: &RegionalRuntime,
    buffers: &RuntimeFrameBuffers,
    view: &SharedFlightView,
    joined: u32,
) -> (usize, u32) {
    let drawn = frame_links(buffers)
        .find(|link| link.gufi == view.gufi)
        .map(|link| link.key);
    let key = drawn.unwrap_or(if joined != 0 { joined } else { view.address });
    let blocks = surveillance::surveillance_block_policies(&rt.surveillance);
    let block = blocks
        .binary_search_by_key(&key, |block| block.address)
        .ok()
        .and_then(|at| blocks.get(at));
    let shown = match block {
        None => 2,
        Some(block) => usize::from(
            drawn.is_none()
                || block.detail != TrafficBlockDetail::Full
                || block.flight_callsign.is_none(),
        ),
    };
    // A unit is named by its center's three letters first.
    let ours = |unit: [u8; 8]| unit.starts_with(rt.centre.get(..3).unwrap_or_default());
    let offered = view.handoff_state == oa_flight::HO_OFFERED && ours(view.handoff_to);
    let rest = if ours(view.owner_unit) || offered {
        0
    } else {
        3
    };
    (rest + shown, key)
}

/// A run that tallies notes, for one frame, where each plan was drawn and where the interface gave
/// it as joined.
pub(in super::super) fn note(runtime: &RegionalRuntime, views: &[SharedFlightView], now_ns: i64) {
    let Some(buffers) = runtime.frame_buffers.as_ref() else {
        return;
    };
    let Ok(mut workspace) = runtime.probe_workspace.lock() else {
        return;
    };
    let Some(probe) = workspace.tally_mut() else {
        return;
    };
    for link in frame_links(buffers) {
        probe.join.drawn_spans.add(link.gufi, link.key, now_ns);
    }
    for view in views {
        let (join, key) = join_of(runtime, view);
        if matches!(join, dif::JOIN_ADDRESS | dif::JOIN_CODE_CONFIRMED) {
            probe.join.published_spans.add(view.gufi, key, now_ns);
        }
        if join == dif::JOIN_CODE_UNCONFIRMED {
            probe.join.unconfirmed_spans.add(view.gufi, key, now_ns);
        }
        let flying = matches!(
            view.plan_state,
            oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
        );
        if flying {
            let (kind, key) = block_of(runtime, buffers, view, key);
            if let Some(spans) = probe.join.block_spans.get_mut(kind) {
                spans.add(view.gufi, key, now_ns);
            }
        }
        if let Some(spans) = flying
            .then(|| stated_as(runtime, view, now_ns))
            .flatten()
            .and_then(|kind| probe.join.stated_spans.get_mut(kind))
        {
            spans.add(view.gufi, view.address, now_ns);
        }
    }
}
