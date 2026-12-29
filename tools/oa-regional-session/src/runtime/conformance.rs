//! What the altitude conformance check reads of the flight views (OA-DSP-118, OA-FLT-091).

use super::*;
use std::cell::RefCell;

/// The assigned and interim altitudes the altitude conformance check judges a flight against, feet:
/// each only as one level. A cleared or never-stated interim altitude leaves the assigned one as
/// the reference; any other interim form (a block, VFR, at a fix) is authoritative but not one
/// level, so nothing is judged. Either altitude marked in doubt (OA-FLT-045) leaves nothing sure to
/// judge against, as it does in the predictor.
pub(super) fn conformance_levels(view: &SharedFlightView) -> (Option<i32>, Option<i32>) {
    if view.in_doubt(oa_flight::DOUBT_ASSIGNED) || view.in_doubt(oa_flight::DOUBT_INTERIM) {
        return (None, None);
    }
    let level = |altitude: &flight::SharedAltitude| {
        (altitude.form == oa_flight::ALT_SIMPLE).then_some(altitude.a_ft)
    };
    match view.interim.form {
        oa_flight::ALT_NONE | oa_flight::ALT_NIL => (level(&view.assigned), None),
        oa_flight::ALT_SIMPLE => (level(&view.assigned), level(&view.interim)),
        _ => (None, None),
    }
}

/// Whether the altitude the flight of `address` is judged against reached us after its source
/// stated it, as a feed's does: an entry of this session is stamped when it is made.
pub(super) fn level_came_late(
    current: &RefCell<Vec<CurrentFlightView>>,
    corroborated: &RefCell<Vec<SharedFlightView>>,
    address: u32,
) -> bool {
    let place = current
        .borrow()
        .iter()
        .find(|row| row.address == address)
        .and_then(|row| row.view);
    let views = corroborated.borrow();
    let view = place.and_then(|at| views.get(usize::try_from(at).ok()?));
    view.is_some_and(|view| {
        // An interim altitude cleared later than the assigned one was set put that one in force.
        let interim = view.interim.form == oa_flight::ALT_SIMPLE
            || view.interim_stamp.avail_ms > view.assigned_stamp.avail_ms;
        let stamp = if interim {
            view.interim_stamp
        } else {
            view.assigned_stamp
        };
        stamp.avail_ms > stamp.ts_ms
    })
}

/// Gives each track joined to a flight this frame what that flight states of RVSM (OA-CA-008), for
/// conflict alert from the next frame on.
pub(super) fn note_rvsm(
    runtime: &mut RegionalRuntime,
    current: &[CurrentFlightView],
    corroborated: &[SharedFlightView],
) {
    for row in current {
        let view = row
            .view
            .and_then(|at| corroborated.get(usize::try_from(at).ok()?));
        if let Some(view) = view {
            let said = flight::flight_rvsm(&runtime.flights, view.gufi);
            surveillance::surveillance_note_rvsm(&mut runtime.surveillance, row.address, said);
        }
    }
}

/// Every alert the conflict-alert service holds open, shown or only held.
#[cfg(feature = "measure")]
pub(crate) fn regional_ca_open_all(runtime: &RegionalRuntime) -> &[oa_ca::Alert] {
    surveillance::surveillance_ca_open_all(&runtime.surveillance)
}

/// [`surveillance::surveillance_rvsm_unknown_rows`] of the session.
pub(crate) fn rvsm_unknown_rows(runtime: &RegionalRuntime) -> u64 {
    surveillance::surveillance_rvsm_unknown_rows(&runtime.surveillance)
}
