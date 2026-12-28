#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
//! The join of flight plans to tracks by address and by assigned beacon code (OA-FLT-083).

use crate::flight::{
    flight_apply_event, flight_driver_new_bounded, flight_views_for_address, FlightDriver,
    FlightDriverConfig, FlightViewStatus,
};
use crate::input::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};
use crate::plan_join::{
    CodeState, JoinFrame, JoinTally, PlanJoin, TrackCode, LIST_MAX, NO_SLOT, PLAN_QUIET_MS,
};

const CENTRE: [u8; 4] = *b"ZAU1";

fn driver(capacity: usize) -> FlightDriver {
    flight_driver_new_bounded(
        FlightDriverConfig {
            flight_capacity: capacity,
            refusal_log_capacity: capacity,
            conflict_log_capacity: capacity,
        },
        64,
    )
    .expect("bounded driver config is valid")
}

/// A flight event of the facility's centre at `ms` of source time.
fn event(gufi: u128, address: u32, ms: i64, operation: FlightOperation) -> NormalizedEvent {
    NormalizedEvent {
        source_message_id: None,
        receipt_ns: ms * 1_000_000,
        input_receipt_ns: ms * 1_000_000,
        source_ns: ms * 1_000_000,
        sequence: u64::try_from(ms).unwrap_or(0),
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: address,
        },
        centre: CENTRE,
        kind: EventKind::Flight(operation),
    }
}

/// The flights of a test and the time of their last operation.
struct Plans {
    d: FlightDriver,
    ms: i64,
    capacity: u32,
}

impl Plans {
    fn new() -> Self {
        Self::with_capacity(16)
    }

    fn with_capacity(capacity: u32) -> Self {
        Self {
            d: driver(capacity as usize),
            ms: 1_000,
            capacity,
        }
    }

    fn apply(&mut self, gufi: u128, address: u32, operation: FlightOperation) {
        self.ms += 1_000;
        flight_apply_event(&mut self.d, &event(gufi, address, self.ms, operation))
            .expect("whole-millisecond stamps");
        self.d.heard_all_along(self.ms);
    }

    /// An active plan of flight `gufi`, with the address and the code it states, if any.
    fn plan(&mut self, gufi: u128, address: Option<u32>, code: Option<u16>) {
        self.plan_in(2, gufi, address, code);
    }

    /// As [`Self::plan`] with the plan's status: 1 proposed, 2 active.
    fn plan_in(&mut self, status: u8, gufi: u128, address: Option<u32>, code: Option<u16>) {
        let mut plan_id = *b"PLAN00000000";
        plan_id[4..].copy_from_slice(format!("{gufi:08}").as_bytes());
        self.apply(gufi, 0, FlightOperation::SetPlan { plan_id, status });
        if let Some(address) = address {
            self.apply(gufi, address, FlightOperation::SetAddress);
        }
        if let Some(code) = code {
            self.apply(gufi, 0, FlightOperation::SetBeacon { code });
        }
    }

    fn slot_of(&self, gufi: u128) -> u32 {
        (0..self.capacity)
            .find(|&slot| crate::flight::plan_gufi(&self.d, slot) == Some(gufi))
            .expect("the flight is in the table")
    }
}

fn track(key: u32, code: u16) -> TrackCode {
    TrackCode {
        key,
        code,
        state: CodeState::Current,
        callsign: [0; 8],
    }
}

fn silent(key: u32) -> TrackCode {
    TrackCode {
        key,
        code: 0,
        state: CodeState::None,
        callsign: [0; 8],
    }
}

/// One cutoff: the tracks, and the join they and the plans make.
fn frame(
    join: &mut PlanJoin,
    plans: &Plans,
    tracks: &[TrackCode],
    tally: Option<&mut JoinTally>,
) -> JoinFrame {
    let into = join.tracks_at(0);
    into.extend_from_slice(tracks);
    join.compute(&plans.d, CENTRE, tally)
}

fn join() -> PlanJoin {
    PlanJoin::new(16, 16)
}

const A: u32 = 0x00ab_0001;
const B: u32 = 0x00ab_0002;
const C: u32 = 0x00ab_0003;
const CODE: u16 = 0o4123;

// Derivation: plan 1 states no address and the discrete code 4123; the track at B reports 4123 and
// nothing else does. The track joins the plan by code; a track that reports another code, and
// the plan's own place in the table, do not.
// REQ: OA-FLT-083
#[test]
fn a_discrete_code_one_plan_holds_and_one_track_reports_joins() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    let f = frame(&mut j, &plans, &[track(B, CODE), track(C, 0o2222)], None);
    assert_eq!((f.by_code, f.by_address, f.by_both, f.joined), (1, 0, 0, 1));
    assert!(j.joined(B));
    assert!(!j.joined(C));
    assert_eq!(j.plan_of(B), Some(plans.slot_of(1)));
    assert_eq!(j.row(B).unwrap().by_address, NO_SLOT);
    assert_eq!(j.code_joins().len(), 1);
    assert_eq!(f.ambiguous_codes + f.conflicts + f.refused_plans, 0);
}

// Derivation: each code that is not discrete, held by the one plan and reported by the one track,
// joins nothing: 1200, 7000 and 4100, 2200 (ending 00), 7500, 7600 and 7700. Both sides are
// counted as refused. A reserved code of Table A-1 that does not end in 00 (4401, 7777, 1255) is
// refused the same way.
// REQ: OA-FLT-083
#[test]
fn each_non_discrete_code_is_refused() {
    for code in [
        0o1200, 0o7000, 0o4100, 0o2200, 0o0100, 0o7500, 0o7600, 0o7700, 0o4401, 0o7777, 0o1255,
    ] {
        let mut plans = Plans::new();
        plans.plan(1, None, Some(code));
        let mut j = join();
        let mut tally = JoinTally::default();
        let f = frame(&mut j, &plans, &[track(B, code)], Some(&mut tally));
        assert_eq!(f.by_code, 0, "{code:04o} joined");
        assert!(!j.joined(B), "{code:04o} joined");
        assert_eq!((f.refused_plans, f.refused_tracks), (1, 1), "{code:04o}");
        assert!(tally.refused_codes.contains(&code));
    }
}

// Derivation: two live plans hold 4123 and one track reports it: the code is ambiguous and joins
// nothing, and the one plan that holds a different code still joins its own track.
// REQ: OA-FLT-083
#[test]
fn two_plans_on_one_code_join_nothing_and_are_counted() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    plans.plan(2, None, Some(CODE));
    plans.plan(3, None, Some(0o2345));
    let mut j = join();
    let mut tally = JoinTally::default();
    let f = frame(
        &mut j,
        &plans,
        &[track(A, CODE), track(B, 0o2345)],
        Some(&mut tally),
    );
    assert_eq!(f.ambiguous_codes, 1);
    assert!(!j.joined(A));
    assert!(j.joined(B));
    assert_eq!(f.by_code, 1);
    assert_eq!(tally.ambiguous_codes.len(), 1);
}

// Derivation: one plan holds 4123 and two tracks report it: ambiguous, nothing joins, counted once.
// A code two tracks report that no plan holds is not counted: nothing was left unjoined by it.
// REQ: OA-FLT-083
#[test]
fn two_tracks_on_one_code_join_nothing_and_are_counted() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    let f = frame(
        &mut j,
        &plans,
        &[
            track(A, CODE),
            track(B, CODE),
            track(C, 0o3333),
            track(0x00ab_0004, 0o3333),
        ],
        None,
    );
    assert_eq!(f.ambiguous_codes, 1);
    assert_eq!((f.by_code, f.joined), (0, 0));
}

// Derivation: one plan holds 4123. The track at A last gave 4123 longer ago than the bound and the
// track at B gives it now: the code is held twice, so it is ambiguous and joins nothing, though B is
// the only current report; a code only a stale track holds is no join and no ambiguity. A track whose
// two sources are at odds holds no code, so it neither joins nor counts against another.
// REQ: OA-FLT-083
#[test]
fn a_track_that_still_holds_the_code_stale_makes_it_ambiguous() {
    let stale = |key| TrackCode {
        key,
        code: CODE,
        state: CodeState::Stale,
        callsign: [0; 8],
    };
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    let f = frame(&mut j, &plans, &[stale(A), track(B, CODE)], None);
    assert_eq!(
        (f.ambiguous_codes, f.by_code, f.tracks_with_code),
        (1, 0, 1)
    );
    assert!(!j.joined(B));
    let f = frame(&mut j, &plans, &[stale(A)], None);
    assert_eq!(
        (f.ambiguous_codes, f.by_code, f.tracks_with_code),
        (0, 0, 0)
    );
    let odds = TrackCode {
        key: A,
        code: CODE,
        state: CodeState::Conflict,
        callsign: [0; 8],
    };
    let f = frame(&mut j, &plans, &[odds, track(B, CODE)], None);
    assert_eq!((f.ambiguous_codes, f.by_code), (0, 1));
    assert!(j.joined(B));
}

// Derivation: plan 1 states address A and code 4123. The track at A reports 2222 and the track at B
// reports 4123, so the code alone picks B and the address picks A. The address stands: A is joined
// by address, B is not joined, the disagreement is counted as a conflict and listed with its
// reason. A second case: plan 2 holds code 3333 and no address, and the track at A reports 3333,
// but A is plan 3's by address: the code join is refused, and A stays plan 3's.
// REQ: OA-FLT-083
#[test]
fn the_address_join_wins_when_the_code_picks_another_track() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), Some(CODE));
    let mut j = join();
    let mut tally = JoinTally::default();
    let tracks = [track(A, 0o2222), track(B, CODE)];
    let f = frame(&mut j, &plans, &tracks, Some(&mut tally));
    assert_eq!((f.by_address, f.by_code, f.conflicts), (1, 0, 1));
    assert_eq!(
        (f.both_agree, f.both_disagree, f.both_unverifiable),
        (0, 1, 0)
    );
    assert_eq!(j.plan_of(A), Some(plans.slot_of(1)));
    assert!(!j.joined(B));
    assert_eq!(tally.disagreements.len(), 1);
    let listed = &tally.disagreements[0];
    assert_eq!((listed.gufi, listed.address, listed.code_track), (1, A, B));
    assert!(
        listed.reason.contains("current code 2222"),
        "{}",
        listed.reason
    );

    let mut plans = Plans::new();
    plans.plan(3, Some(A), None);
    plans.plan(2, None, Some(0o3333));
    let mut j = join();
    let f = frame(&mut j, &plans, &[track(A, 0o3333)], None);
    assert_eq!((f.by_address, f.by_code, f.conflicts), (1, 0, 1));
    assert_eq!(j.plan_of(A), Some(plans.slot_of(3)));
}

// Derivation: plan 1 states address A and code 4123 and the track at A reports 4123: both joins are
// the one plan and the code alone agrees with the address. A plan whose address names no live
// track joins by code and is counted as one the address cannot check.
// REQ: OA-FLT-083
#[test]
fn a_code_that_agrees_with_the_address_is_a_join_by_both() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), Some(CODE));
    plans.plan(2, Some(C), Some(0o2345));
    let mut j = join();
    let f = frame(&mut j, &plans, &[track(A, CODE), track(B, 0o2345)], None);
    assert_eq!((f.by_address, f.by_code, f.by_both), (1, 2, 1));
    assert_eq!(
        (f.both_agree, f.both_disagree, f.both_unverifiable),
        (1, 0, 1)
    );
    assert_eq!(f.plans_with_both, 2);
    assert_eq!(f.conflicts, 0);
    assert_eq!(j.plan_of(B), Some(plans.slot_of(2)));
}

// Derivation: an address two live plans state joins no plan by address, but the aircraft has a
// plan, so the track is joined for the conflict alert; a track with a plan of nobody's address and
// no code is not.
// REQ: OA-FLT-083
#[test]
fn an_address_two_plans_state_is_a_plan_held_but_no_address_join() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), None);
    plans.plan(2, Some(A), None);
    let mut j = join();
    let f = frame(&mut j, &plans, &[silent(A), silent(B)], None);
    assert_eq!((f.by_address, f.joined), (0, 1));
    assert!(j.joined(A));
    assert_eq!(j.row(A).unwrap().address_claims, 2);
    assert!(!j.joined(B));
    assert_eq!(j.plan_of(A), None);
}

// Derivation: frame 1 joins plan 1 to the track at B by 4123. In frame 2 the track reports 5555
// (not stale, not gone): the join is gone in that frame and counted once as the code changed. In
// frame 3 the code is back: it joins again, and a join made again is not an end.
// REQ: OA-FLT-083
#[test]
fn a_code_change_ends_the_join_at_the_next_frame() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    let mut tally = JoinTally::default();
    assert_eq!(
        frame(&mut j, &plans, &[track(B, CODE)], Some(&mut tally)).by_code,
        1
    );
    let f = frame(&mut j, &plans, &[track(B, 0o5555)], Some(&mut tally));
    assert_eq!((f.by_code, f.ended_code_changed), (0, 1));
    assert!(!j.joined(B));
    let f = frame(&mut j, &plans, &[track(B, 0o5555)], Some(&mut tally));
    assert_eq!(f.ended_code_changed, 0);
    let f = frame(&mut j, &plans, &[track(B, CODE)], Some(&mut tally));
    assert_eq!((f.by_code, f.ended_code_changed), (1, 0));
    assert_eq!(tally.code_joins_made, 2);
    assert_eq!(tally.ended_code_changed, 1);
}

// Derivation: the track keeps reporting 4123, but the report is older than the bound at frame 2: the
// join ends as stale, with the code unchanged. A code that stopped being held at all is a change.
// REQ: OA-FLT-083
#[test]
fn a_stale_code_ends_the_join() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    assert_eq!(frame(&mut j, &plans, &[track(B, CODE)], None).by_code, 1);
    let stale = TrackCode {
        key: B,
        code: CODE,
        state: CodeState::Stale,
        callsign: [0; 8],
    };
    let f = frame(&mut j, &plans, &[stale], None);
    assert_eq!((f.by_code, f.ended_stale, f.ended_code_changed), (0, 1, 0));
    assert!(!j.joined(B));
    // Back to current and away to none: a code no longer held is a code changed away.
    assert_eq!(frame(&mut j, &plans, &[track(B, CODE)], None).by_code, 1);
    let f = frame(&mut j, &plans, &[silent(B)], None);
    assert_eq!((f.ended_code_changed, f.ended_stale), (1, 0));
    // Two sources at odds is not a code either.
    assert_eq!(frame(&mut j, &plans, &[track(B, CODE)], None).by_code, 1);
    let odds = TrackCode {
        key: B,
        code: CODE,
        state: CodeState::Conflict,
        callsign: [0; 8],
    };
    let f = frame(&mut j, &plans, &[odds], None);
    assert_eq!((f.by_code, f.ended_code_changed), (0, 1));
}

// Derivation: the join ends the frame after its plan is dropped, completed or cancelled, or its
// code changes; the track that is gone ends it too. Each is counted under its own cause.
// REQ: OA-FLT-083
#[test]
fn a_dropped_plan_ends_the_join_and_so_does_each_other_end_of_it() {
    for (label, ending) in [
        ("drop", Some(FlightOperation::Drop)),
        ("complete", Some(FlightOperation::Complete)),
        ("cancel", Some(FlightOperation::Cancel)),
    ] {
        let mut plans = Plans::new();
        plans.plan(1, None, Some(CODE));
        let mut j = join();
        assert_eq!(
            frame(&mut j, &plans, &[track(B, CODE)], None).by_code,
            1,
            "{label}"
        );
        plans.apply(1, 0, ending.unwrap());
        let f = frame(&mut j, &plans, &[track(B, CODE)], None);
        assert_eq!((f.by_code, f.ended_plan_dropped), (0, 1), "{label}");
        assert!(!j.joined(B), "{label}");
        assert_eq!(f.plans_live, 0, "{label}");
    }
    // The plan is recoded: the old code no longer names it.
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    frame(&mut j, &plans, &[track(B, CODE)], None);
    plans.apply(1, 0, FlightOperation::SetBeacon { code: 0o2345 });
    let f = frame(&mut j, &plans, &[track(B, CODE)], None);
    assert_eq!((f.by_code, f.ended_other), (0, 1));
    // The track ends.
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    frame(&mut j, &plans, &[track(B, CODE)], None);
    let f = frame(&mut j, &plans, &[], None);
    assert_eq!((f.by_code, f.ended_track_gone), (0, 1));
}

// Derivation: plan 1 joins the track at A; in the next frame its code is on the track at B and A
// reports another. The plan is B's now and A has none: the join follows the code and never
// stays with the first track. The same plan is never joined to two tracks by code.
// REQ: OA-FLT-083
#[test]
fn no_join_persists_to_a_different_track() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    let mut j = join();
    frame(&mut j, &plans, &[track(A, CODE), track(B, 0o1111)], None);
    assert!(j.joined(A) && !j.joined(B));
    let f = frame(&mut j, &plans, &[track(A, 0o1111), track(B, CODE)], None);
    assert!(!j.joined(A) && j.joined(B));
    assert_eq!((f.by_code, f.ended_code_changed), (1, 1));
    assert_eq!(j.code_joins().len(), 1);
    assert_eq!(j.code_joins()[0].key, B);
}

// Derivation: two runs of the same plans and the same tracks, frame by frame, give frame for frame
// the same counts, the same joins and the same tally, however many times they are made, in whatever
// order the tracks were listed in, and with the buffers dirty from an earlier frame.
// REQ: OA-FLT-083
#[test]
fn the_same_inputs_give_the_same_joins_in_any_listing_order() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    plans.plan(2, Some(A), Some(0o2345));
    plans.plan(3, None, Some(0o3456));
    plans.plan(4, None, Some(0o3456));
    let frames: Vec<Vec<TrackCode>> = vec![
        vec![track(A, 0o2345), track(B, CODE), track(C, 0o3456)],
        vec![track(C, 0o3456), track(A, 0o2345), track(B, 0o5555)],
        vec![track(B, CODE), track(C, 0o1200), track(A, 0o2222)],
    ];
    let run = |reverse: bool| {
        let mut j = join();
        let mut tally = JoinTally::default();
        let mut seen = Vec::new();
        for tracks in &frames {
            let mut tracks = tracks.clone();
            if reverse {
                tracks.reverse();
            }
            let f = frame(&mut j, &plans, &tracks, Some(&mut tally));
            seen.push((f, j.code_joins().to_vec()));
        }
        (seen, tally)
    };
    let (first, tally_first) = run(false);
    assert_eq!(first, run(false).0);
    let (reversed, tally_reversed) = run(true);
    assert_eq!(first, reversed);
    assert_eq!(tally_first, tally_reversed);
    // And the frames are not all the same: the test sees something.
    assert!(first.iter().any(|(f, _)| f.by_code > 0));
    assert!(first.iter().any(|(f, _)| f.ended_code_changed > 0));
    assert!(first.iter().any(|(f, _)| f.ambiguous_codes > 0));
}

// Derivation: 30 plans each state an address and a code that picks a track other than the one the
// address names; the address tracks report no code. The tally counts all 30 and lists the first 20,
// each with its own reason, in the order of the plans.
// REQ: OA-FLT-083
#[test]
fn the_tally_lists_at_most_twenty_wrong_joins() {
    let mut plans = Plans::with_capacity(64);
    let mut tracks = Vec::new();
    for n in 0..30u128 {
        let address = 0x00cd_0000 + u32::try_from(n).unwrap();
        let wrong = 0x00ce_0000 + u32::try_from(n).unwrap();
        let code = 0o4001 + u16::try_from(n).unwrap();
        plans.plan(n + 1, Some(address), Some(code));
        tracks.push(silent(address));
        tracks.push(track(wrong, code));
    }
    let mut j = PlanJoin::new(64, 64);
    let mut tally = JoinTally::default();
    let f = frame(&mut j, &plans, &tracks, Some(&mut tally));
    assert_eq!((f.both_disagree, f.conflicts), (30, 30));
    assert_eq!(tally.both_disagree.len(), 30);
    assert_eq!(tally.disagreements.len(), LIST_MAX);
    let first: Vec<u128> = tally.disagreements.iter().map(|d| d.gufi).collect();
    assert_eq!(first, (1..=20).collect::<Vec<u128>>());
    assert!(tally
        .disagreements
        .iter()
        .all(|d| d.reason.contains("no code")));
}

// Derivation: the buffers are reserved once and a frame does not grow them.
// REQ: OA-REG-081
#[test]
fn a_frame_allocates_nothing() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), Some(CODE));
    plans.plan(2, None, Some(0o2345));
    let mut j = join();
    let reserved = j.reserved_bytes();
    assert!(reserved > 0);
    for _ in 0..3 {
        frame(
            &mut j,
            &plans,
            &[track(A, CODE), track(B, 0o2345), track(C, 0o1200)],
            None,
        );
        assert_eq!(j.reserved_bytes(), reserved);
    }
}

/// The statuses the feed publishes of `plans`' flight 1, as `oa_flight::ST_*`.
fn published(plans: &mut Plans, status: u8) {
    let plan_id = *b"PLAN00000001";
    plans.apply(1, 0, FlightOperation::StatusFromFeed { status, plan_id });
}

// Derivation: plan 1 states address A and code 4123 and its own aircraft flies, the track at A
// reporting 4123. Cancelled, it joins nothing; published active again it joins that track by the
// ordinary rules, from the address and code the record holds.
// REQ: OA-FLT-089, OA-FLT-083
#[test]
fn a_plan_the_feed_opens_again_joins_its_own_aircraft_by_the_ordinary_rules() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), Some(CODE));
    let mut j = join();
    let flying = [track(A, CODE)];
    assert_eq!(frame(&mut j, &plans, &flying, None).by_both, 1);
    published(&mut plans, oa_flight::ST_CANCELLED);
    assert_eq!(frame(&mut j, &plans, &flying, None).joined, 0);
    assert!(!j.joined(A));
    published(&mut plans, oa_flight::ST_ACTIVE);
    assert_eq!(frame(&mut j, &plans, &flying, None).by_both, 1);
    assert_eq!(j.plan_of(A), Some(plans.slot_of(1)));
}

// Derivation: the feed's first word of plan 1 is that it dropped it, and its aircraft flies at A.
// Held dropped, it joins nothing; published active it joins that track by the ordinary rules.
// REQ: OA-FLT-089, OA-FLT-083
#[test]
fn a_flight_first_published_dropped_joins_no_track_until_its_plan_is_active() {
    let mut plans = Plans::new();
    published(&mut plans, oa_flight::ST_DROPPED);
    plans.apply(1, A, FlightOperation::SetAddress);
    let mut j = join();
    let flying = [track(A, CODE)];
    let f = frame(&mut j, &plans, &flying, None);
    assert_eq!((f.joined, j.joined(A)), (0, false));
    published(&mut plans, oa_flight::ST_ACTIVE);
    assert_eq!(frame(&mut j, &plans, &flying, None).by_address, 1);
    assert_eq!(j.plan_of(A), Some(plans.slot_of(1)));
}

// Derivation: while plan 1 was ended, plan 2 was filed with the same address and code, and the
// track at A is now plan 2's. Plan 1 opened again is a second claimant: by the ordinary rules
// neither the address nor the code gives the track a plan, so no flight data is on it.
// REQ: OA-FLT-089, OA-FLT-083
#[test]
fn a_plan_opened_again_after_another_took_its_address_and_code_is_on_no_aircraft() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), Some(CODE));
    published(&mut plans, oa_flight::ST_CANCELLED);
    plans.plan(2, Some(A), Some(CODE));
    let mut j = join();
    let flying = [track(A, CODE)];
    frame(&mut j, &plans, &flying, None);
    assert_eq!(j.plan_of(A), Some(plans.slot_of(2)));
    published(&mut plans, oa_flight::ST_ACTIVE);
    let f = frame(&mut j, &plans, &flying, None);
    assert_eq!((f.by_address, f.by_code, f.by_both), (0, 0, 0));
    assert_eq!(j.row(A).unwrap().address_claims, 2);
    assert_eq!(j.plan_of(A), None);
}

// Derivation: flight 1 is active, states no address and holds 4123; flight 2 is its next leg,
// proposed, at the address of the track that reports 4123. Flight 2 takes no address join, so the
// code join of flight 1 is not refused; the track is still one with a plan. Were the proposed plan
// joined by the address, the code join would be a conflict and flight 2 the track's.
// REQ: OA-FLT-090
#[test]
fn a_proposed_next_leg_does_not_keep_the_flying_plans_code_join_off_the_track() {
    let mut plans = Plans::new();
    plans.plan(1, None, Some(CODE));
    plans.plan_in(1, 2, Some(A), None);
    let mut j = join();
    let f = frame(&mut j, &plans, &[track(A, CODE)], None);
    assert_eq!((f.by_address, f.by_code, f.conflicts), (0, 1, 0));
    let row = j.row(A).unwrap();
    assert_eq!((row.by_address, row.by_code), (NO_SLOT, plans.slot_of(1)));
    // The flight view of the address finds the proposed plan, which does not hold the code's
    // plan off; that is what the replay notice tells of.
    let mut views = Vec::with_capacity(16);
    let found = flight_views_for_address(&mut plans.d, A, CENTRE, i64::MAX, &mut views);
    assert!(!j.differs_before_10());
    assert!(!j.address_holds(A, &found, &views));
    assert!(j.differs_before_10());
}

// Derivation: an active plan and a proposed one state one address. The active one is the track's;
// two active ones stay open, as two proposed ones do.
// REQ: OA-FLT-090
#[test]
fn a_proposed_plan_beside_one_under_way_does_not_count() {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), None);
    plans.plan_in(1, 2, Some(A), None);
    plans.plan_in(1, 3, Some(B), None);
    plans.plan_in(1, 4, Some(B), None);
    let mut j = join();
    frame(&mut j, &plans, &[silent(A), silent(B)], None);
    assert_eq!(j.row(A).unwrap().by_address, plans.slot_of(1));
    assert!(!j.row(A).unwrap().open());
    assert_eq!(j.row(B).unwrap().by_address, NO_SLOT);
    assert!(j.row(B).unwrap().open());
    let mut views = Vec::with_capacity(16);
    let found = flight_views_for_address(&mut plans.d, A, CENTRE, i64::MAX, &mut views);
    assert_eq!(
        (found.status, found.claimants, views.len()),
        (FlightViewStatus::Found, 1, 1)
    );
    assert_eq!(views[0].gufi, 1);
}

// Derivation: a proposed plan alone at its address. A track that reports no code, another code or
// the plan's code long ago is not joined to it by the address, and is still a track with a plan
// for the conflict alert. One that reports the plan's code now is.
// REQ: OA-FLT-090
#[test]
fn a_proposed_plan_alone_joins_by_address_only_under_its_assigned_code() {
    let mut plans = Plans::new();
    plans.plan_in(1, 1, Some(A), Some(CODE));
    let mut j = join();
    let stale = TrackCode {
        state: CodeState::Stale,
        ..track(A, CODE)
    };
    for said in [silent(A), track(A, 0o2222), stale] {
        frame(&mut j, &plans, &[said], None);
        assert_eq!(j.row(A).unwrap().by_address, NO_SLOT, "{said:?}");
        assert!(j.joined(A));
    }
    frame(&mut j, &plans, &[track(A, CODE)], None);
    assert_eq!(j.row(A).unwrap().by_address, plans.slot_of(1));
    plans.plan_in(1, 2, Some(A), None);
    frame(&mut j, &plans, &[track(A, CODE)], None);
    assert_eq!(j.row(A).unwrap().by_address, NO_SLOT, "not the only one");
    let mut plans = Plans::new();
    plans.plan_in(1, 1, Some(A), Some(0o1200));
    frame(&mut j, &plans, &[track(A, 0o1200)], None);
    assert_eq!(j.row(A).unwrap().by_address, NO_SLOT, "not discrete");
}

/// Two plans under way that state `A`, the second's last message `apart_ms` after the first's.
fn two_under_way(apart_ms: i64) -> Plans {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), None);
    // The second plan's two operations end `apart_ms` after the first's last.
    plans.ms += apart_ms - 2_000;
    plans.plan(2, Some(A), None);
    plans
}

fn claimants_of_a(plans: &mut Plans) -> usize {
    let mut views = Vec::with_capacity(4);
    flight_views_for_address(&mut plans.d, A, CENTRE, i64::MAX, &mut views).claimants
}

// Derivation: of two plans under way at one address, the first was last heard one millisecond
// longer ago than the limit: it does not count beside the second. At the limit exactly it does, so
// the address is left open.
// REQ: OA-FLT-092
#[test]
fn a_plan_quiet_longer_than_the_limit_does_not_count_beside_one_heard_since() {
    for (apart, quiet) in [(PLAN_QUIET_MS, false), (PLAN_QUIET_MS + 1, true)] {
        let mut plans = two_under_way(apart);
        let mut join = join();
        frame(&mut join, &plans, &[silent(A)], None);
        let heard = if quiet { plans.slot_of(2) } else { NO_SLOT };
        assert_eq!(join.row(A).expect("a row").by_address, heard, "{apart}");
        assert_eq!(claimants_of_a(&mut plans), if quiet { 1 } else { 2 });
    }
}

// Derivation: the quiet plan is owned by a unit of the facility: it
// counts beside the one heard since, at the join and for the block.
// REQ: OA-FLT-092
#[test]
fn a_quiet_plan_of_ours_counts_beside_one_heard_since() {
    let mut plans = two_under_way(PLAN_QUIET_MS + 1);
    plans.apply(1, 0, FlightOperation::SetOwner { unit: *b"ZAU 0001" });
    plans.ms += PLAN_QUIET_MS;
    plans.plan(2, Some(A), None);
    let mut join = join();
    frame(&mut join, &plans, &[silent(A)], None);
    assert_eq!(join.row(A).expect("a row").by_address, NO_SLOT);
    assert_eq!(claimants_of_a(&mut plans), 2);
}

// Derivation: with both plans quiet, which a third flight's later message makes of them, neither
// is chosen; and under the rules before 11, which had no limit, a quiet plan counts.
// REQ: OA-FLT-092
#[test]
fn quiet_plans_with_none_heard_since_and_plans_of_earlier_rules_all_count() {
    let mut plans = two_under_way(PLAN_QUIET_MS + 1);
    plans.d.set_quiet_ms(i64::MAX);
    assert_eq!(claimants_of_a(&mut plans), 2);
    plans.d.set_quiet_ms(PLAN_QUIET_MS);
    plans.ms += 2 * PLAN_QUIET_MS;
    plans.plan(3, Some(B), None);
    let mut join = join();
    frame(&mut join, &plans, &[silent(A)], None);
    assert_eq!(join.row(A).expect("a row").by_address, NO_SLOT);
    assert_eq!(claimants_of_a(&mut plans), 2);
}

fn said(key: u32, code: u16, callsign: &[u8; 8]) -> TrackCode {
    TrackCode {
        callsign: *callsign,
        ..track(key, code)
    }
}

/// Plan 1: the flight `ABC042` at address A with the code [`CODE`].
fn named_plan() -> Plans {
    let mut plans = Plans::new();
    plans.plan(1, Some(A), Some(CODE));
    plans.apply(
        1,
        0,
        FlightOperation::SetIdentity {
            callsign: *b"ABC042\0\0",
            departure: *b"KORD\0\0\0\0\0\0\0\0",
            arrival: *b"KMDW\0\0\0\0\0\0\0\0",
        },
    );
    plans
}

// Derivation: the track at the plan's address says another flight's name and another discrete code,
// and the track at B reports the plan's code. The address does not join and B joins by code, as for
// a plan with no address. With either the plan's name (its number with or without leading zeros, or
// with a priority letter before it), another name of the same number, the plan's code, a code
// that is not discrete, or no name, the address joins as before.
// REQ: OA-FLT-095
#[test]
fn an_address_whose_track_says_another_name_and_another_code_does_not_join() {
    let plans = named_plan();
    let mut j = join();
    let other = said(A, 0o2222, b"XYZ355\0\0");
    let f = frame(&mut j, &plans, &[other, track(B, CODE)], None);
    assert_eq!((f.by_address, f.by_code, f.conflicts), (0, 1, 0));
    assert_eq!(j.plan_of(B), Some(plans.slot_of(1)));
    assert!(!j.joined(A));
    assert!(j.address_refused(A));
    assert!(j.differs_before_17());
    let mut claimed = Vec::new();
    j.claimed_addresses(&plans.d, &mut claimed);
    assert_eq!(claimed, []);
    for kept in [
        said(A, 0o2222, b"ABC042\0\0"),
        said(A, 0o2222, b"ABC42\0\0\0"),
        said(A, 0o2222, b"LABC42\0\0"),
        said(A, 0o2222, b"TABC042\0"),
        said(A, 0o2222, b"XY42\0\0\0\0"),
        said(A, CODE, b"XYZ355\0\0"),
        said(A, 0o1200, b"XYZ355\0\0"),
        track(A, 0o2222),
    ] {
        let mut j = join();
        frame(&mut j, &plans, &[kept], None);
        assert_eq!(j.plan_of(A), Some(plans.slot_of(1)), "{kept:?}");
        assert!(!j.address_refused(A) && !j.differs_before_17());
    }
}

// Derivation: the plan's code changes from 4123 to 5201 and the track at A still reports 4123 under
// another name. For 60 s the old code counts as the plan's; after that the address does not join.
// REQ: OA-FLT-095
#[test]
fn the_code_a_plan_had_counts_for_a_minute_after_it_changes() {
    let mut plans = named_plan();
    plans.apply(1, 0, FlightOperation::SetBeacon { code: 0o5201 });
    let changed_ms = plans.ms;
    let old = said(A, CODE, b"XYZ355\0\0");
    for (now_ms, joined) in [(changed_ms + 59_999, true), (changed_ms + 60_000, false)] {
        let mut j = join();
        j.tracks_at(now_ms * 1_000_000).push(old);
        j.compute(&plans.d, CENTRE, None);
        assert_eq!(j.joined(A), joined, "at {now_ms}");
    }
}
