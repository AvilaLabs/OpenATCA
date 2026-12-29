//! What the reports say of whether an aircraft is on the ground (OA-REG-022): one record for each
//! address with a live track, and what a ground report does to it.

use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct CausalOrder {
    // NormalizedEvent.sequence is shared by all POS/GROUND events in Surveillance source order.
    pub(super) source_ns: i64,
    pub(super) sequence: u64,
}
const _: () = assert!(core::mem::size_of::<CausalOrder>() == 16);

/// What the latest ground evidence for an address says. Three inputs are kept apart: an airborne
/// position (`Airborne`), a ground report (`OnGround`), and a tie or a contradicted ground report
/// (`Unknown`). The default is `Airborne`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum GroundEvidence {
    #[default]
    Airborne,
    OnGround,
    Unknown,
}

/// One entry per live address: the latest causal order and what that evidence says. It replaces
/// the prior eight-byte ground timestamp with a 24-byte value, adding at most 16 bytes per
/// configured live-track slot. It is only ever cloned for a checkpoint, never written as bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GroundCausality {
    pub(super) latest: CausalOrder,
    pub(super) state: GroundEvidence,
}
const _: () = assert!(core::mem::size_of::<GroundCausality>() == 24);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PhaseCandidateStatus {
    Applicable,
    Unmatched,
    Stale,
}

/// The ground record of `address`, or the one it is given when it has none: airborne as of the newest
/// ADS-B report its track took, so that a ground report older than that is stale. With the radar
/// fusion a report is only queued when it is offered, so a track confirmed by it has no record until
/// its next position; a plot says nothing of the ground, and a track of plots alone takes any report.
fn record_of(s: &Surveillance, address: u32) -> GroundCausality {
    if let Some(record) = s.ground_transitions.get(&address) {
        return *record;
    }
    let newest_ns = match s.tracks.radar() {
        Some(radar) => radar.last_adsb_ns(address),
        None => tracker_last_update_ns(s.trk(), address),
    };
    GroundCausality {
        latest: CausalOrder {
            source_ns: newest_ns.unwrap_or(i64::MIN),
            sequence: 0,
        },
        state: GroundEvidence::Airborne,
    }
}

fn is_live(s: &Surveillance, address: u32) -> bool {
    tracker_live_iter(s.trk()).any(|(live, _)| live == address)
}

/// Whether a ground report of `address` has no room for the record it would need.
pub(super) fn ground_records_full(s: &Surveillance, address: u32) -> bool {
    !s.ground_transitions.contains_key(&address)
        && s.ground_transitions.len() >= s.profile.max_tracks
        && is_live(s, address)
}

/// What the stage says of a phase report: a refusal is of that report alone, and only a failed
/// session is an error, which refuses the step.
pub(crate) fn phase_stage(
    s: &Surveillance,
    event: &NormalizedEvent,
) -> Result<Result<(), SurveillanceStageError>, String> {
    match surveillance_stage_unbegun_event(s, event) {
        Err(SurveillanceStageError::FailedSession) => {
            Err(SurveillanceStageError::FailedSession.message().into())
        }
        stage => Ok(stage),
    }
}

/// Classifies phase evidence against the live tracker and its current causal key. This is the
/// single consumer-side applicability decision used by cutoff admission. A report the stage refuses
/// is applicable: it goes through the step as an item of its own, which sets it aside and counts it.
pub(crate) fn phase_candidate_status(
    s: &Surveillance,
    event: &NormalizedEvent,
) -> PhaseCandidateStatus {
    if surveillance_stage_unbegun_event(s, event).is_err() {
        return PhaseCandidateStatus::Applicable;
    }
    let address = event.identity.aircraft_address;
    if !is_live(s, address) {
        return PhaseCandidateStatus::Unmatched;
    }
    let (order, reported) = reported_by(event);
    if ground_resolution(&record_of(s, address), order, reported).is_some() {
        PhaseCandidateStatus::Applicable
    } else {
        PhaseCandidateStatus::Stale
    }
}

/// The causal key of a phase report and what it says.
fn reported_by(event: &NormalizedEvent) -> (CausalOrder, GroundEvidence) {
    let order = CausalOrder {
        source_ns: event.source_ns,
        sequence: event.sequence,
    };
    let reported = if matches!(event.kind, EventKind::Ground) {
        GroundEvidence::OnGround
    } else {
        GroundEvidence::Unknown
    };
    (order, reported)
}

pub(crate) fn record_non_applicable_phase_count(
    s: &mut Surveillance,
    status: PhaseCandidateStatus,
    count: u64,
) {
    match status {
        PhaseCandidateStatus::Applicable => {}
        PhaseCandidateStatus::Unmatched => {
            s.ground_transitions_unmatched = s.ground_transitions_unmatched.saturating_add(count);
        }
        PhaseCandidateStatus::Stale => {
            s.ground_transitions_stale = s.ground_transitions_stale.saturating_add(count);
        }
    }
}

/// True while the address's last ground report is under [`GROUND_EXPIRY_NS`] old at `now_ns`
/// (a report stamped up to the allowed 2 s ahead of its receipt has a negative age and holds).
fn ground_is_current(ground: &BTreeMap<u32, GroundCausality>, address: u32, now_ns: i64) -> bool {
    ground
        .get(&address)
        .is_some_and(|record| record_is_current(record, now_ns))
}

fn record_is_current(record: &GroundCausality, now_ns: i64) -> bool {
    record.state == GroundEvidence::OnGround
        && now_ns.saturating_sub(record.latest.source_ns) < GROUND_EXPIRY_NS
}

/// The addresses on the ground at `now_ns` and the time of the report that says so, for the radar
/// fusion to hold their tracks (OA-TRK-454).
pub(super) fn held_on_ground(
    ground: &BTreeMap<u32, GroundCausality>,
    now_ns: i64,
) -> impl Iterator<Item = (u32, i64)> + '_ {
    ground
        .iter()
        .filter(move |(_, record)| record_is_current(record, now_ns))
        .map(|(&address, record)| (address, record.latest.source_ns))
}

/// The ground state a block shows, from `GroundCausality::state`. `OnGround` under
/// [`GROUND_EXPIRY_NS`] old shows `OnGround`; an expired one shows `Unknown` (OA-REG-022).
/// `Unknown` (a tie, or a contradicted ground report) shows `Unknown` and does not expire: only a
/// later airborne position or ground report changes it. `Airborne` or no entry shows nothing.
pub(super) fn ground_for_block(
    ground: &BTreeMap<u32, GroundCausality>,
    address: u32,
    now_ns: i64,
) -> TrafficGround {
    match ground.get(&address).map(|evidence| evidence.state) {
        Some(GroundEvidence::OnGround) => {
            if ground_is_current(ground, address, now_ns) {
                TrafficGround::OnGround
            } else {
                TrafficGround::Unknown
            }
        }
        Some(GroundEvidence::Unknown) => TrafficGround::Unknown,
        Some(GroundEvidence::Airborne) | None => TrafficGround::NotReported,
    }
}

pub(super) fn ground_state_for_track(
    ground: &BTreeMap<u32, GroundCausality>,
    address: u32,
    now_ns: i64,
) -> u8 {
    if ground_is_current(ground, address, now_ns) {
        oa_ca::ON_GROUND
    } else {
        oa_ca::GROUND_UNKNOWN
    }
}

pub(super) fn ground_state_for_msaw(
    ground: &BTreeMap<u32, GroundCausality>,
    address: u32,
    now_ns: i64,
) -> u8 {
    if ground_is_current(ground, address, now_ns) {
        oa_msaw::ON_GROUND
    } else {
        oa_msaw::GROUND_UNKNOWN
    }
}

/// What a report of state `reported` at `order` does to an address's ground evidence: the new
/// latest order and state, or `None` when the report is stale. The later `(source time, sequence)`
/// wins. Two reports at one source time with different states cannot be ordered by the stream:
/// the result is `Unknown`, whichever came first.
pub(super) fn ground_resolution(
    evidence: &GroundCausality,
    order: CausalOrder,
    reported: GroundEvidence,
) -> Option<(CausalOrder, GroundEvidence)> {
    if order.source_ns == evidence.latest.source_ns && reported != evidence.state {
        return Some((order.max(evidence.latest), GroundEvidence::Unknown));
    }
    (order > evidence.latest).then_some((order, reported))
}

/// Takes a report of `reported` at `order` for a live track. False, nothing changed, when it is
/// stale or there is no room for a record the address does not have yet.
fn advance_if_newer(
    s: &mut Surveillance,
    address: u32,
    order: CausalOrder,
    reported: GroundEvidence,
) -> bool {
    let Some((latest, state)) = ground_resolution(&record_of(s, address), order, reported) else {
        return false;
    };
    set_record(s, address, GroundCausality { latest, state })
}

/// Sets the record of a live track. With the table full the records of tracks that have ended since
/// the last frame make room; false when there is none even so.
fn set_record(s: &mut Surveillance, address: u32, record: GroundCausality) -> bool {
    if let Some(held) = s.ground_transitions.get_mut(&address) {
        *held = record;
        return true;
    }
    let max_tracks = s.profile.max_tracks;
    if s.ground_transitions.len() >= max_tracks {
        let live: BTreeSet<u32> = tracker_live_iter(s.trk()).map(|(live, _)| live).collect();
        s.ground_transitions.retain(|held, _| live.contains(held));
    }
    let room = s.ground_transitions.len() < max_tracks;
    if room {
        s.ground_transitions.insert(address, record);
    }
    room
}

/// Notes a position report as airborne evidence of its address, if that has a live track. With no
/// room for its record the address goes without one, and the report is used all the same.
pub(super) fn update_position_causality(s: &mut Surveillance, address: u32, order: CausalOrder) {
    if s.ground_transitions.contains_key(&address) {
        advance_if_newer(s, address, order, GroundEvidence::Airborne);
    } else if is_live(s, address) {
        let first = GroundCausality {
            latest: order,
            state: GroundEvidence::Airborne,
        };
        set_record(s, address, first);
    }
}

/// Whether a ground report was taken or a velocity dropped, after either of which the rules before 12
/// can have made other tracks (OA-REG-136).
pub(crate) fn tracks_differ_before_12(s: &Surveillance) -> bool {
    s.ground_transitions_applied > 0 || oa_track::tracker_stats(s.trk()).velocity_gated > 0
}

/// Whether any track was updated with a report, which the rules before 19 can have done otherwise
/// (OA-REG-136).
pub(crate) fn tracks_updated(s: &Surveillance) -> bool {
    oa_track::tracker_stats(s.trk()).applied > 0
}

pub(super) fn apply_ground_event(s: &mut Surveillance, event: &NormalizedEvent) {
    let address = event.identity.aircraft_address;
    if !is_live(s, address) {
        s.ground_transitions_unmatched = s.ground_transitions_unmatched.saturating_add(1);
        return;
    }
    let (order, reported) = reported_by(event);
    if !advance_if_newer(s, address, order, reported) {
        s.ground_transitions_stale = s.ground_transitions_stale.saturating_add(1);
        return;
    }
    s.ground_transitions_applied = s.ground_transitions_applied.saturating_add(1);
    // An airborne track whose address reports on the ground stops where the report finds it
    // instead of carrying on at the speed it landed at (OA-TRK-454). The radar fusion, which has
    // yet to apply the reports before this one, holds it in the frame's advance.
    if let Some(own) = s.tracks.own_mut() {
        oa_track::tracker_hold_on_ground(own, address, event.source_ns);
    }
}

/// A report that says the state is not known. It may replace older evidence and counts nothing.
pub(super) fn apply_ground_unknown_event(s: &mut Surveillance, event: &NormalizedEvent) {
    let address = event.identity.aircraft_address;
    if is_live(s, address) {
        let (order, reported) = reported_by(event);
        advance_if_newer(s, address, order, reported);
    }
}

/// Forgets the ground transitions of aircraft that are not live.
pub(super) fn prune_ground_to_live(ground: &mut BTreeMap<u32, GroundCausality>, live: &[LiveRow]) {
    ground.retain(|address, _| {
        live.binary_search_by_key(address, |row| row.address)
            .is_ok()
    });
}

/// Fills the table with the records of addresses that have no track, for a test.
#[cfg(test)]
pub(crate) fn fill_ground_records(s: &mut Surveillance) {
    let dead = (1..).take(s.profile.max_tracks);
    s.ground_transitions = dead.map(|a| (a, GroundCausality::default())).collect();
}
