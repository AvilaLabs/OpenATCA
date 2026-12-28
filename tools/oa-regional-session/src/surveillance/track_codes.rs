//! What each track holds of its code and callsign, as the plan join reads it.

use super::{tracker_live_iter, Surveillance, NO_IDENT};

/// Fills `out`, emptied first, with the code each confirmed track holds at the frame at `now_ns`
/// (OA-FLT-083): the code and whether it was given within [`crate::plan_join::CODE_AGE_NS`] of the
/// frame, is older, is held as not known (two sources at odds) or is none. In the tracker's order;
/// nothing is read from a plan.
pub(crate) fn surveillance_track_codes(
    s: &Surveillance,
    now_ns: i64,
    out: &mut Vec<crate::plan_join::TrackCode>,
) {
    use crate::plan_join::{CodeState, TrackCode, CODE_AGE_NS};
    out.clear();
    let tracker = s.trk();
    for (key, _) in tracker_live_iter(tracker) {
        // An aircraft the controller dropped, or an area file leaves untagged, is joined to no
        // plan by the automatic joins; it is a track all the same (OA-TRK-455).
        if s.control.unassociated(key) {
            continue;
        }
        let Some((code, conflict, at)) = oa_track_core::tracker_held_ident(tracker, key) else {
            continue;
        };
        let (code, state) = if code == NO_IDENT || code > oa_flight::CODE_MAX {
            (0, CodeState::None)
        } else if conflict != 0 {
            (code, CodeState::Conflict)
        } else if at != oa_track_core::NO_IDENT_NS
            && (0..=CODE_AGE_NS).contains(&now_ns.saturating_sub(at))
        {
            (code, CodeState::Current)
        } else {
            (code, CodeState::Stale)
        };
        let callsign = s
            .track_callsigns
            .get(&key)
            .map_or([0; 8], |said| said.callsign);
        out.push(TrackCode {
            key,
            code,
            state,
            callsign,
        });
    }
}
