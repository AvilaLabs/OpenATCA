//! Which plan the session shows on which track: what the presentation interface gives as joined,
//! and the record a measuring run keeps of it and of what was drawn (row w5-03). Shell (B1, B3).

use oa_display_interface as dif;

use super::{frame_links, RegionalRuntime};
use crate::flight::{plan_gufi, SharedFlightView};
use crate::plan_join::NO_SLOT;

/// How the plan of `view` is joined to a track, and the track's key. By the address: only the
/// plan the session takes as that track's (the frame's corroborated plan); a plan whose address
/// names a track and is not that one is unconfirmed. Else by its assigned beacon code, with the
/// position check confirming it or not (yet). None joined has no key.
pub(crate) fn join_of(rt: &RegionalRuntime, view: &SharedFlightView) -> (u8, u32) {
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
        if !drawn && live {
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
    }
}
