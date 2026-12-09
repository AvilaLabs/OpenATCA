//! A flood of forged addresses and the raw picture's decision (OA-DSP-146, OA-TRK-450): a refusal by
//! the pool or the reserve is a deliberate, counted disposition and never a failure of the tracker.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

const REAL: u32 = 0x123456;
const FRAMES: i64 = 6;
/// Forged addresses with two reports each in a frame (the 300 s at 10,000 a second of the 12,288
/// profile are measured in `oa-track-core` `flood_bound`).
const PAIRS: u32 = 400;

/// A session with a 1,024-place table (a pool of 256, a reserve of 128): the rule is the same at any
/// size, and a debug build cannot run frames of the 12,288 profile in useful time (six frames of 200
/// events took 28 s there, and each takes longer than the last).
fn session() -> Surveillance {
    let profile = SurveillanceProfile {
        max_tracks: 1_024,
        max_candidate_pairs: 1_024 * 1_023 / 2,
        max_open_alerts: 1_024,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    surveillance_new_with_profile(test_model(), test_config(100.0), profile).expect("session")
}

/// One frame at second `t`: `real` reports of the real aircraft (0 or 1, a flight plan backs it), then
/// `pairs` forged addresses with two reports each (nothing backs them), the decision and the finish.
/// Returns whether the frame was drawn as the raw picture.
fn flood_frame(s: &mut Surveillance, t: i64, real: bool, pairs: u32, first: u32) -> bool {
    let time = t * SECOND_NS;
    surveillance_begin(s, time).expect("begin");
    let mut seq = u64::try_from(t).unwrap() * 1_000_000;
    if real {
        seq += 1;
        let mut event = position(time, time, REAL, seq);
        event.identity.flight_gufi = u128::from(REAL);
        surveillance_event_backed(s, &event, true).expect("event");
    }
    for k in 0..pairs {
        let address = 0x800000 + first + k;
        for source_ns in [time - SECOND_NS / 2, time] {
            seq += 1;
            let mut event = position(time, source_ns, address, seq);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(s, &event).expect("event");
        }
    }
    let raw = surveillance_evaluate_tracking(s, time, true);
    let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
    surveillance_finish_with_visibility(s, None, !raw, reason).expect("finish");
    raw
}

// Derivation: 1,024 places give a pool of 256. 400 forged addresses a frame with two reports each fill
// it in the first frame, and every later frame has all 400 refused (counted as `pool_refused`) beside
// one real aircraft the tracker takes: 6 frames, 2,000 refused addresses at least. No frame is drawn
// as the raw picture.
// REQ: OA-DSP-146, OA-TRK-450
#[test]
fn a_pairs_flood_never_steps_the_scope_down_to_the_raw_picture() {
    let mut s = session();
    for t in 1..=FRAMES {
        let first = u32::try_from(t).unwrap() * PAIRS;
        assert!(!flood_frame(&mut s, t, true, PAIRS, first), "frame {t}");
    }
    let st = tracker_stats(s.trk());
    assert!(st.pool_refused >= 2_000, "{}", st.pool_refused);
    assert_eq!(st.capacity_refused, 0);
    assert!(!surveillance_raw_fallback(&s).is_active());
    assert_eq!(surveillance_raw_fallback(&s).log().len(), 0);
}

// The same flood in frames where the tracker takes no report at all (the real aircraft is silent):
// the pool refusals are a counted reason, not a failure to take reports it should have taken, so the
// scope does not step down however long the frames last (more than the 3 s stale limit of the raw picture).
// REQ: OA-DSP-146, OA-TRK-450
#[test]
fn a_flood_frame_in_which_nothing_is_taken_is_not_a_failure_of_the_tracker() {
    let mut s = session();
    for t in 1..=3 {
        let first = u32::try_from(t).unwrap() * PAIRS;
        assert!(!flood_frame(&mut s, t, true, PAIRS, first));
    }
    for t in 4..4 + FRAMES {
        let first = u32::try_from(t).unwrap() * PAIRS;
        assert!(!flood_frame(&mut s, t, false, PAIRS, first), "frame {t}");
    }
    assert_eq!(surveillance_raw_fallback(&s).log().len(), 0);
}

// A report whose only change of counters is `pool_refused` is `Held`, one whose only change is
// `capacity_refused` (a full table) is still `Refused`, and no counter moved is `Refused`.
// REQ: OA-DSP-146, OA-TRK-450
#[test]
fn only_a_pool_refusal_is_a_counted_hold_and_a_full_table_stays_a_refusal() {
    use crate::raw_fallback::Offer;
    let before = TrackerStats::default();
    let mut pooled = before;
    pooled.pool_refused += 1;
    let mut full = before;
    full.capacity_refused += 1;
    assert_eq!(raw_outcome(&before, &pooled), Offer::Held);
    assert_eq!(raw_outcome(&before, &full), Offer::Refused);
    assert_eq!(raw_outcome(&before, &before), Offer::Refused);
}

/// A session of the 12,288-place scale profile, the table of the flood the requirement names.
fn full_profile_session() -> Surveillance {
    let profile = crate::runtime::RegionalRunProfile::scale_tracks().surveillance;
    assert_eq!(profile.max_tracks, 12_288);
    surveillance_new_with_profile(test_model(), test_config(100.0), profile).expect("session")
}

/// `frames` frames of `pairs` forged addresses with two reports each beside one real aircraft, on the
/// 12,288 profile; returns the frames drawn as the raw picture.
fn full_profile_flood(frames: i64, pairs: u32) -> i64 {
    let mut s = full_profile_session();
    let mut raw_frames = 0;
    let started = std::time::Instant::now();
    for t in 1..=frames {
        let first = u32::try_from(t).unwrap() * pairs;
        if flood_frame(&mut s, t, true, pairs, first) {
            raw_frames += 1;
        }
        if t % 25 == 0 {
            eprintln!("frame {t} after {:.0} s", started.elapsed().as_secs_f64());
        }
    }
    assert!(!surveillance_raw_fallback(&s).is_active());
    assert_eq!(surveillance_raw_fallback(&s).log().len(), 0);
    assert_eq!(tracker_stats(s.trk()).capacity_refused, 0);
    raw_frames
}

// The flood through the session on the 12,288 profile, two frames of 500 pairs (10,000 pairs a frame
// took 65 s a frame in a debug build): runs in a debug
// build; the 300 s of the requirement are the ignored test below.
// REQ: OA-DSP-146, OA-TRK-450
#[test]
fn a_pairs_flood_on_the_full_profile_does_not_step_the_scope_down_in_its_first_frames() {
    assert_eq!(full_profile_flood(2, 500), 0);
}

// Derivation: 10,000 pairs a second for 300 s through the session on the 12,288-place profile (the
// tracker's own bound is measured in `oa-track-core` `flood_bound`): no frame is drawn as the raw
// picture, no step-down is logged, no address is refused for a full table. Run by the flood-measure
// workflow in a release build.
// REQ: OA-DSP-146, OA-TRK-450
#[test]
#[ignore = "300 s of 10,000 pairs a second: run in a release build by the flood-measure workflow"]
fn a_pairs_flood_on_the_full_profile_never_steps_the_scope_down_for_300_s() {
    assert_eq!(full_profile_flood(300, 10_000), 0);
}
