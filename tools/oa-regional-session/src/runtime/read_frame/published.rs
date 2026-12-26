//! Which plan the session shows on which track: what the presentation interface gives as joined,
//! and the record a measuring run keeps of it and of what was drawn (row w5-03). Shell (B1, B3).

use oa_display_interface as dif;

use super::{frame_links, RegionalRuntime};
use crate::flight::SharedFlightView;
use crate::plan_join::NO_SLOT;

/// How the plan of `view` is joined to a track, and the track's key: by the address the plan
/// states, by its assigned beacon code with the position check confirming it, or by the code
/// with the check not (yet) confirming it. None joined has no key.
pub(crate) fn join_of(rt: &RegionalRuntime, view: &SharedFlightView) -> (u8, u32) {
    let Some(buffers) = rt.frame_buffers.as_ref() else {
        return (dif::JOIN_NONE, 0);
    };
    if view.address != 0 {
        let by_address = buffers
            .join
            .row(view.address)
            .is_some_and(|row| row.address_claims == 1 && row.by_address != NO_SLOT);
        if by_address {
            return (dif::JOIN_ADDRESS, view.address);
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
