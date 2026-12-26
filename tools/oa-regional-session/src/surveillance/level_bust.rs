//! The level bust of each track (OA-DSP-118), and when one judged against an altitude that came over
//! a late feed is told (OA-FLT-091).

use super::*;
use crate::runtime::LIVE_MAX_AGE_NS;
use oa_track_core::alt_conform::{altitude_conform, reference_altitude, AltConform, AltConformMem};

/// One track's altitude conformance: the memory, the newest measurement it has folded in (the
/// decision runs once for each track update, not once a frame) and the alert it gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct AltConformSlot {
    pub(super) source_ns: i64,
    pub(super) mem: AltConformMem,
    /// The altitude the newest update was judged against.
    pub(super) reference_ft: Option<i32>,
    /// The first update of the departure from it that goes on, when one does.
    pub(super) left_ns: Option<i64>,
    /// The newest update's decision.
    pub(super) deviates: bool,
    /// The level bust is told.
    pub(super) alert: bool,
}

/// The altitude conformance of every track that has an assigned or interim altitude, run once for
/// each track update, and the `ALT` mark of each one in `Deviation`. `policies` and `tracks` are
/// both strictly increasing by address. A track that has left the list takes its memory with it; a
/// track with no reference holds none. A level bust judged against an altitude that came over a
/// feed late, as `from_feed` says of its address, is told only once the feed has been heard as of
/// the leaving, or [`LIVE_MAX_AGE_NS`] after it (OA-FLT-091); `now_ns` is the frame's cutoff.
pub(super) fn altitude_deviation_marks(
    s: &mut Surveillance,
    tracks: &[ObservedTrack],
    policies: &[oa_display::core::traffic::TrafficBlockPolicy],
    (now_ns, from_feed): (i64, Option<&dyn Fn(u32) -> bool>),
) -> Vec<BlockAlertMark> {
    s.alt_conform
        .retain(|address, _| tracks.binary_search_by_key(address, |t| t.address).is_ok());
    let mut marks = Vec::new();
    s.ground.alt_on_ground = 0;
    for policy in policies {
        let Ok(index) = tracks.binary_search_by_key(&policy.address, |t| t.address) else {
            continue;
        };
        let Some(track) = tracks.get(index) else {
            continue;
        };
        if policy.assigned_ft.is_none() && policy.interim_ft.is_none() {
            s.alt_conform.remove(&policy.address);
            continue;
        }
        // An aircraft on the ground holds no level to bust: its memory and any alert end, and it is
        // counted (OA-CA-079).
        if on_ground_at(&s.ground.col, index) {
            s.alt_conform.remove(&policy.address);
            s.ground.alt_on_ground = s.ground.alt_on_ground.saturating_add(1);
            continue;
        }
        if !s.alt_conform.contains_key(&policy.address)
            && s.alt_conform.len() >= s.profile.max_tracks
        {
            continue;
        }
        let slot = s.alt_conform.entry(policy.address).or_default();
        // A slot with no update folded yet has `source_ns` 0 and no memory: the first update
        // folds whatever its time, and a later frame with the same update only repeats the alert.
        let first = slot.mem == AltConformMem::default();
        if first || slot.source_ns != track.newest_source_ns {
            let alt = (track.altitude_ft != NONE_I32).then_some(track.altitude_ft);
            // The level rule counts time from the update's own measurement time.
            let state = altitude_conform(
                &mut slot.mem,
                track.newest_source_ns,
                alt,
                policy.assigned_ft,
                policy.interim_ft,
            );
            slot.source_ns = track.newest_source_ns;
            slot.reference_ft = reference_altitude(policy.assigned_ft, policy.interim_ft);
            slot.deviates = state.is_alert();
            slot.alert &= slot.deviates;
            let off = matches!(state, AltConform::Departing | AltConform::Deviation);
            slot.left_ns = off.then(|| slot.left_ns.unwrap_or(track.newest_source_ns));
        }
        // An update that has not yet been judged against a new altitude raises nothing.
        let judged = slot.reference_ft == reference_altitude(policy.assigned_ft, policy.interim_ft);
        if let Some(left_ns) = slot
            .left_ns
            .filter(|_| slot.deviates && !slot.alert && judged)
        {
            let late = from_feed.is_some_and(|from_feed| from_feed(policy.address));
            slot.alert = !late
                || left_ns <= s.flight_heard_ns
                || now_ns.saturating_sub(left_ns) >= LIVE_MAX_AGE_NS;
            // The rules before 10 would have told it here.
            s.separation.rules.rules_10_differ |= !slot.alert;
        }
        if slot.alert {
            marks.push(BlockAlertMark {
                address: policy.address,
                conflict: AlertState::None,
                terrain: AlertState::None,
                // The decision has no acknowledge input: the tag is solid.
                altitude: AlertState::Acknowledged,
                route: AlertState::None,
                sua: AlertState::None,
                conflict_grade: 0,
            });
        }
    }
    // The aircraft the strip names, longest raised first and then by address, whether or not a
    // block is drawn for them.
    let alerting: Vec<u32> = marks.iter().map(|mark| mark.address).collect();
    s.alt_raised.retain(|address, _| alerting.contains(address));
    for address in &alerting {
        if !s.alt_raised.contains_key(address) {
            s.ground.alt_alerts_raised = s.ground.alt_alerts_raised.saturating_add(1);
        }
        s.alt_raised.entry(*address).or_insert(s.frames as u64);
    }
    let mut order: Vec<(u64, u32)> = s.alt_raised.iter().map(|(a, f)| (*f, *a)).collect();
    order.sort_unstable();
    s.notice_alt = order
        .iter()
        .map(|&(_, address)| crate::route_conform::ident_of(policies, address))
        .collect();
    marks
}

/// The frame's `ALT` marks; with no flight policies there is nothing to judge, and no memory.
pub(super) fn level_marks(
    s: &mut Surveillance,
    tracks: &[ObservedTrack],
    policies: Option<&[oa_display::core::traffic::TrafficBlockPolicy]>,
    told: (i64, Option<&dyn Fn(u32) -> bool>),
) -> Vec<BlockAlertMark> {
    match policies {
        Some(policies) => altitude_deviation_marks(s, tracks, policies, told),
        None => {
            s.alt_conform.clear();
            s.alt_raised.clear();
            s.ground.alt_on_ground = 0;
            Vec::new()
        }
    }
}
