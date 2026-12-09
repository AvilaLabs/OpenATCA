//! The raw picture's decision and its products against a real tracker and the session's nets
//! (OA-DSP-146).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

const A: u32 = 0x123456;
const FAIL_MIN: u32 = crate::raw_fallback::FAIL_MIN_OFFERED;

fn session() -> Surveillance {
    surveillance_new(test_model(), test_config(100.0)).expect("session")
}

/// One frame at second `t`: a report of `A` taken by the tracker, then `extra` further events
/// (each `(address, source second)`), then the decision and the finish. True when the frame is the
/// raw picture.
fn frame(s: &mut Surveillance, t: i64, extra: &[(u32, i64)]) -> bool {
    let time = t * SECOND_NS;
    surveillance_begin(s, time).expect("begin");
    let mut seq = u64::try_from(t).unwrap() * 100;
    for (address, source) in std::iter::once((A, t)).chain(extra.iter().copied()) {
        seq += 1;
        let mut event = position(time, source * SECOND_NS, address, seq);
        event.identity.flight_gufi = u128::from(address);
        surveillance_event(s, &event).expect("event");
    }
    let raw = surveillance_evaluate_tracking(s, time, true);
    let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
    surveillance_finish_with_visibility(s, None, !raw, reason).expect("finish");
    raw
}

// A report the tracker refuses as late, after one it took in the same frame, with a source time
// 3 s or more behind the newest, starts no stale clock: eight such frames in a row never trip the
// picture, and the ten frames of the return count through them.
// REQ: OA-DSP-146
#[test]
fn a_late_report_refused_after_accepted_ones_never_trips_or_breaks_the_recovery() {
    let mut s = session();
    for t in 100..110 {
        assert!(!frame(&mut s, t, &[(A, t - 10)]), "frame {t}");
    }
    assert_eq!(s.raw.counts().enters, 0);
    // Tripped by the drill, then the same frames bring the tracks back on the tenth.
    surveillance_inject_tracker_failure(&mut s, true);
    let many: Vec<(u32, i64)> = (1..=FAIL_MIN).map(|k| (0x200000 + k, 110)).collect();
    assert!(frame(&mut s, 110, &many));
    surveillance_inject_tracker_failure(&mut s, false);
    for t in 111..120 {
        assert!(frame(&mut s, t, &[(A, t - 10)]), "frame {t}");
    }
    assert!(!frame(&mut s, 120, &[(A, 110)]));
    let c = s.raw.counts();
    assert_eq!((c.enters, c.exits), (1, 1));
}

/// The raw table of a session at frame `frame_ns` holding one report of `A` at the test position,
/// with the stated source and arrival times, and the targets the picture draws from it.
fn drawn_after(source_ns: i64, arrival_ns: i64, frame_ns: i64) -> (usize, Option<i64>) {
    let mut s = session();
    s.raw.begin_frame(frame_ns);
    s.raw
        .note_report(A, (source_ns, arrival_ns, 410_000_000, -870_000_000));
    prepare_raw_scope(&mut s, frame_ns).expect("prepare");
    (
        targets_columns(&s.scope.set).addr.len(),
        s.raw.newest_age_ns(frame_ns),
    )
}

// The picture keeps a report by its age since arrival: one that arrived exactly 3 s before the frame
// is drawn and one 1 ns older is not, whatever its own stamp says, so a feed whose stamps lag
// arrival is not blanked. The notice states the newest report's source age.
// REQ: OA-DSP-146
#[test]
fn the_raw_picture_keeps_a_report_by_arrival_age_and_the_notice_states_its_source_age() {
    let t = 100 * SECOND_NS;
    assert_eq!(drawn_after(t, t - 3 * SECOND_NS, t).0, 1);
    assert_eq!(drawn_after(t, t - 3 * SECOND_NS - 1, t).0, 0);
    // A stamp 20 s behind the arrival: drawn, and the notice says 20.0 s.
    let (drawn, age) = drawn_after(t - 20 * SECOND_NS, t, t);
    assert_eq!(drawn, 1);
    assert_eq!(raw_age_line(age, 0), "NEWEST REPORT 20.0 S OLD");
}

/// `n` aircraft, each reporting at source second `source` and arriving in the frame at `t`.
fn reports(s: &mut Surveillance, t: i64, source: i64, n: u32) -> bool {
    let extra: Vec<(u32, i64)> = (1..n).map(|k| (A + k, source)).collect();
    frame_with_first(s, t, (A, source), &extra)
}

fn frame_with_first(s: &mut Surveillance, t: i64, first: (u32, i64), extra: &[(u32, i64)]) -> bool {
    let time = t * SECOND_NS;
    surveillance_begin(s, time).expect("begin");
    let mut seq = u64::try_from(t).unwrap() * 100;
    for (address, source) in std::iter::once(first).chain(extra.iter().copied()) {
        seq += 1;
        let mut event = position(time, source * SECOND_NS, address, seq);
        event.identity.flight_gufi = u128::from(address);
        surveillance_event(s, &event).expect("event");
    }
    let raw = surveillance_evaluate_tracking(s, time, true);
    let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
    surveillance_finish_with_visibility(s, None, !raw, reason).expect("finish");
    raw
}

// A reconnect replays reports the tracker has seen. Six aircraft's reports repeated for five
// frames in a quiet area are duplicates, and the same six with a source far behind are late; the
// tracker refuses none for a reason of its own, so neither trips the picture, and each is counted
// apart.
// REQ: OA-DSP-146
#[test]
fn a_reconnect_replay_of_seen_reports_is_counted_apart_and_does_not_trip() {
    let mut s = session();
    assert!(!reports(&mut s, 100, 100, 6));
    assert!(!reports(&mut s, 101, 101, 6));
    // The frame at 102 repeats the reports of 101, then of 90.
    for t in 102..107 {
        assert!(!reports(&mut s, t, 101, 6), "duplicates at {t}");
    }
    for t in 107..112 {
        assert!(!reports(&mut s, t, 90, 6), "late at {t}");
    }
    let c = s.raw.counts();
    assert_eq!(c.enters, 0);
    assert!(c.duplicates >= 30, "{c:?}");
    assert!(c.late >= 30, "{c:?}");
}

/// One frame of the two aircraft in conflict (same place), the second `t` of the run; `fault`
/// makes the tracker fail in it.
fn conflict_frame(s: &mut Surveillance, t: i64, fault: bool) -> (bool, SurveillanceFrame) {
    let time = t * SECOND_NS;
    surveillance_begin(s, time).expect("begin");
    for (k, address) in [A, A + 1].into_iter().enumerate() {
        let mut event = position(
            time,
            time,
            address,
            u64::try_from(t).unwrap() * 10 + k as u64,
        );
        event.identity.flight_gufi = u128::from(address);
        surveillance_event(s, &event).expect("event");
    }
    if fault {
        s.raw.note_fault();
    }
    let raw = surveillance_evaluate_tracking(s, time, true);
    let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
    let frame = surveillance_finish_with_visibility(s, None, !raw, reason).expect("finish");
    (raw, frame)
}

// An alert open when tracking fails is withheld, not lost: every raw frame counts it, it is neither
// closed nor opened again, and the first cycle after the return to tracks carries on from it with no
// onset and no closure.
// REQ: OA-DSP-146
#[test]
fn an_alert_open_at_failure_is_withheld_through_the_raw_picture_and_carries_on_after() {
    let mut s = session();
    let mut open = None;
    for t in 1..=6 {
        let (raw, frame) = conflict_frame(&mut s, t, false);
        assert!(!raw);
        open = frame.ca_open.first().copied().or(open);
    }
    let open = open.expect("the pair is in conflict before the failure");
    // The failure frame and nine healthy frames: all raw, the alert counted in each.
    let (raw, frame) = conflict_frame(&mut s, 7, true);
    assert!(raw);
    assert_eq!(frame.withheld_alerts, 1);
    for t in 8..=16 {
        let (raw, frame) = conflict_frame(&mut s, t, false);
        assert!(raw, "frame {t}");
        assert_eq!(frame.withheld_alerts, 1, "frame {t}");
        assert!(frame.ca_closed.is_empty());
        let held = oa_ca::ca_open(&s.ca);
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].start_ns, open.start_ns);
    }
    let (raw, frame) = conflict_frame(&mut s, 17, false);
    assert!(!raw);
    assert_eq!(frame.withheld_alerts, 0);
    assert!(frame.ca_closed.is_empty(), "{:?}", frame.ca_closed);
    assert_eq!(frame.ca_open.len(), 1);
    assert_eq!(frame.ca_open[0].start_ns, open.start_ns);
    assert_eq!(frame.ca_open[0].end_ns, 17 * SECOND_NS);
    assert!(frame.ca_open[0].ticks_conflict > open.ticks_conflict);
}

// A terrain warning open when tracking fails is counted as withheld in the raw frame, and is still
// open in the service, not closed by the failure.
// REQ: OA-DSP-146
#[test]
fn a_terrain_warning_open_at_failure_is_counted_as_withheld() {
    let mut s = loss_session(8);
    let step_frame = |s: &mut Surveillance, step: i64, fault: bool| {
        let time = step * SECOND_NS;
        surveillance_begin(s, time).expect("begin");
        let mut event = position_with(
            time,
            0x0010_0001,
            u64::try_from(step).unwrap(),
            -870_000_000,
            0,
            Some(1_500 - 10 * i32::try_from(step).unwrap()),
        );
        if let EventKind::Position {
            vertical_rate_fpm, ..
        } = &mut event.kind
        {
            *vertical_rate_fpm = Some(-600);
        }
        surveillance_event(s, &event).expect("event");
        if fault {
            s.raw.note_fault();
        }
        let raw = surveillance_evaluate_tracking(s, time, true);
        let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
        let frame = surveillance_finish_with_visibility(s, None, !raw, reason).expect("finish");
        (raw, frame)
    };
    let mut step = 1;
    loop {
        let (_, frame) = step_frame(&mut s, step, false);
        if frame.msaw.as_ref().is_some_and(|m| !m.open.is_empty()) {
            break;
        }
        step += 1;
        assert!(step < 60, "a warning opens");
    }
    let (raw, frame) = step_frame(&mut s, step + 1, true);
    assert!(raw);
    assert_eq!(frame.withheld_msaw_records, 1);
    assert_eq!(frame.withheld_alerts, 1);
    let (raw, frame) = step_frame(&mut s, step + 2, false);
    assert!(raw);
    assert_eq!(frame.withheld_msaw_records, 1);
}

/// A raw frame at second `t` whose table is given directly, `(address, latitude, longitude)`, each
/// arriving at the frame time. The stats of the frame, or the refusal of the frame.
fn raw_frame_of(
    s: &mut Surveillance,
    t: i64,
    reports: &[(u32, i32, i32)],
) -> Result<crate::raw_fallback::RawFrameStats, String> {
    let time = t * SECOND_NS;
    surveillance_begin(s, time)?;
    for &(address, lat, lon) in reports {
        s.raw.note_report(address, (time, time, lat, lon));
    }
    s.raw.note_fault();
    assert!(surveillance_evaluate_tracking(s, time, true));
    surveillance_finish_with_visibility(
        s,
        None,
        false,
        Some(ProductUnavailableReason::TrackingFailed),
    )?;
    Ok(s.raw.counts().frame)
}

// The notice says how many positions it could not show, and nothing when none.
// REQ: OA-DSP-146
#[test]
fn the_notice_adds_how_many_positions_are_not_shown() {
    assert_eq!(
        raw_age_line(Some(1_500_000_000), 0),
        "NEWEST REPORT 1.5 S OLD"
    );
    assert_eq!(
        raw_age_line(Some(1_500_000_000), 12),
        "NEWEST REPORT 1.5 S OLD  12 NOT SHOWN"
    );
    assert_eq!(
        raw_age_line(None, 1),
        "NO POSITION REPORT RECEIVED  1 NOT SHOWN"
    );
}

// A table that is full refuses the addresses it has no room for, counts them, and the frame is still
// drawn: the count reaches the notice and the frame's stats, and the frame is not a refused one.
// REQ: OA-DSP-146
#[test]
fn a_full_raw_table_is_counted_in_the_notice_and_does_not_refuse_the_frame() {
    let mut s = session();
    s.raw = crate::raw_fallback::RawFallback::new(2);
    let reports: Vec<(u32, i32, i32)> =
        (0..5).map(|k| (A + k, 410_000_000, -870_000_000)).collect();
    let stats = raw_frame_of(&mut s, 10, &reports).expect("the frame is drawn");
    assert_eq!(stats.not_shown, 3);
    assert_eq!(targets_columns(&s.scope.set).addr.len(), 2);
    let notice = (0..s.scope.list.texts.x.len())
        .map(|row| text_at(&s.scope.list, row))
        .find(|text| text.starts_with("NEWEST REPORT"))
        .expect("the age line");
    assert!(notice.ends_with("3 NOT SHOWN"), "{notice}");
}

// A position that is not on the globe, or that does not project, in the raw table cannot reach the
// frame's checks: the frame is drawn, the position is counted as not shown, and the targets are the
// good ones. A frame of tracks that lost a target for room is still refused.
// REQ: OA-DSP-146
#[test]
fn invalid_and_unprojectable_raw_positions_never_reach_the_frame_checks() {
    let mut s = session();
    let stats = raw_frame_of(
        &mut s,
        10,
        &[
            (A, 410_000_000, -870_000_000),
            (A + 1, 950_000_000, 0),
            (A + 2, 0, 1_900_000_000),
            (A + 3, 899_999_999, 0),
        ],
    )
    .expect("the frame is drawn");
    assert!(stats.not_shown >= 2, "{stats:?}");
    assert_eq!(targets_columns(&s.scope.set).addr.first().copied(), Some(A));
    let mut info = oa_scope_replay::frame::FrameInfo {
        scene: Default::default(),
        traffic: Default::default(),
        convert: Default::default(),
        refused: 0,
        malformed: 0,
        stamp_clipped: false,
        ownership_clipped: false,
        safety_stats: Some(Default::default()),
        coast: Default::default(),
    };
    assert!(checked_scope_info(&info, false).is_ok());
    info.refused = 1;
    assert!(checked_scope_info(&info, false).is_err());
    assert!(checked_scope_info(&info, true).is_ok());
    info.convert.invalid_position = 1;
    assert!(checked_scope_info(&info, true).is_err());
}

// The nets do not run in the raw picture: the cycle it returns is empty and Unavailable for
// maintenance, and the state table says the same for the conflict-alert net, each frame.
// REQ: OA-DSP-146
#[test]
fn the_raw_picture_nets_return_an_empty_unavailable_cycle_and_say_so_in_the_state_table() {
    let mut s = session();
    let cycle = raw_picture_nets(&mut s, 5 * SECOND_NS).expect("nets");
    assert_eq!(
        cycle.report,
        NetReport::Unavailable {
            reason: Reason::Maintenance
        }
    );
    assert_eq!(cycle.stats, oa_ca::CycleStats::default());
    assert_eq!((cycle.work_short, cycle.input_short), (0, 0));
    let status =
        oa_safety::net::net_status(&s.states, &s.inhibits, NetId::ConflictAlert, 5 * SECOND_NS);
    assert_eq!(
        status.state,
        oa_safety::net::NetState::Unavailable {
            reason: Reason::Maintenance
        }
    );
    // With a terrain-warning service both nets say it.
    let mut with_msaw = loss_session(8);
    raw_picture_nets(&mut with_msaw, 5 * SECOND_NS).expect("nets");
    for net in [NetId::ConflictAlert, NetId::Msaw] {
        let state =
            oa_safety::net::net_status(&with_msaw.states, &with_msaw.inhibits, net, 5 * SECOND_NS)
                .state;
        assert_eq!(
            state,
            oa_safety::net::NetState::Unavailable {
                reason: Reason::Maintenance
            },
            "{net:?}"
        );
    }
}

// A raw frame reads `Withheld(TrackingFailed)` for the tracks and the conflict-alert product and no
// pending point-out is lost to it; a frame of tracks reads `Available` again.
// REQ: OA-DSP-146
#[test]
fn a_raw_frame_withholds_the_products_as_tracking_failed_and_keeps_the_pending_pointouts() {
    let mut s = session();
    let pending = vec![crate::commands::PendingPointOut {
        address: A,
        from: *b"SECTOR1\0",
        to: *b"SECTOR2\0",
    }];
    set_pointout_pending(&mut s, pending.clone());
    let (raw, frame) = conflict_frame(&mut s, 1, true);
    assert!(raw);
    let withheld = ProductAvailability::Withheld(ProductUnavailableReason::TrackingFailed);
    assert_eq!(frame.track_product, withheld);
    assert_eq!(frame.ca_product, withheld);
    assert_eq!(s.pointout_pending, pending);
    for t in 2..=10 {
        let (raw, _) = conflict_frame(&mut s, t, false);
        assert!(raw);
        assert_eq!(s.pointout_pending, pending);
    }
    let (raw, frame) = conflict_frame(&mut s, 11, false);
    assert!(!raw);
    assert_eq!(frame.track_product, ProductAvailability::Available);
    assert_eq!(s.pointout_pending, pending);
}

/// One frame as the runtime runs it, with `n` reports of other aircraft besides `A`: the decision
/// before the finish, the finish, and the picture the frame was drawn as. `(active, frame)`.
fn drilled_frame(s: &mut Surveillance, t: i64, n: u32) -> (bool, SurveillanceFrame) {
    let time = t * SECOND_NS;
    surveillance_begin(s, time).expect("begin");
    let mut seq = u64::try_from(t).unwrap() * 1000;
    for address in std::iter::once(A).chain((0..n).map(|k| 0x300000 + k)) {
        seq += 1;
        let mut event = position(time, t * SECOND_NS, address, seq);
        event.identity.flight_gufi = u128::from(address);
        surveillance_event(s, &event).expect("event");
    }
    let raw = surveillance_evaluate_tracking(s, time, true);
    let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
    let frame = surveillance_finish_with_visibility(s, None, !raw, reason).expect("finish");
    (surveillance_raw_fallback(s).is_active(), frame)
}

// A tracker that takes some reports and silently drops the rest steps the scope down to the raw
// picture on the frame the shortfall has been held for the stated frames, with the full failure's
// notice, and not before; the picture is never blank; it returns on the recovery frame.
// REQ: OA-DSP-146
#[test]
fn a_tracker_that_silently_drops_some_reports_steps_down_like_a_full_failure() {
    use crate::raw_fallback::{RawFallbackCause, PARTIAL_HOLD_FRAMES, RECOVERY_FRAMES};
    let mut s = session();
    for t in 1..=10 {
        assert!(!drilled_frame(&mut s, t, 30).0, "frame {t}");
    }
    assert_eq!(s.raw.counts().unexplained, 0);
    surveillance_inject_partial_failure(&mut s, 2);
    let held = i64::from(PARTIAL_HOLD_FRAMES);
    for t in 11..11 + held - 1 {
        let (raw, frame) = drilled_frame(&mut s, t, 30);
        assert!(!raw, "frame {t}");
        assert_eq!(frame.track_product, ProductAvailability::Available);
    }
    let (raw, frame) = drilled_frame(&mut s, 10 + held, 30);
    assert!(raw);
    let withheld = ProductAvailability::Withheld(ProductUnavailableReason::TrackingFailed);
    assert_eq!(
        (frame.track_product, frame.ca_product),
        (withheld, withheld)
    );
    assert!(frame.displayed > 0, "a blank scope");
    assert!(frame
        .warnings
        .iter()
        .any(|w| w.starts_with(RAW_FAILURE_BANNER)));
    assert_eq!(
        surveillance_raw_fallback(&s).log().last().map(|c| c.cause),
        Some(RawFallbackCause::ReportsDropped)
    );
    surveillance_inject_partial_failure(&mut s, 0);
    let from = 11 + held;
    for t in from..from + i64::from(RECOVERY_FRAMES) - 1 {
        assert!(drilled_frame(&mut s, t, 30).0, "frame {t}");
    }
    let (raw, frame) = drilled_frame(&mut s, from + i64::from(RECOVERY_FRAMES) - 1, 30);
    assert!(!raw);
    assert_eq!(frame.track_product, ProductAvailability::Available);
    assert!(s.raw.counts().max_frame_unexplained > 0);
}

// The tracker's normal refusals are counted reasons and never a shortfall: reports of an address
// repeated at the same time (duplicates) and behind its newest (late) for thirty frames.
// REQ: OA-DSP-146
#[test]
fn duplicates_and_late_reports_are_counted_reasons_and_never_trip_the_shortfall() {
    let mut s = session();
    for t in 100..130 {
        assert!(!frame(
            &mut s,
            t,
            &[(A, t), (A, t), (A, t - 10), (A, t - 20), (A, t - 30)]
        ));
    }
    let c = s.raw.counts();
    assert_eq!((c.unexplained, c.enters), (0, 0));
    assert!(c.duplicates + c.late > 0);
}

// A frame whose tracker output cannot be built is drawn as the raw picture, with the full failure's
// notice, and the session goes on: it is counted, logged with its own cause, the live tracks have
// no row and are counted, and the tracks return on the recovery frame.
// REQ: OA-DSP-146
#[test]
fn an_unbuildable_tracker_output_steps_down_to_the_raw_picture_and_the_session_goes_on() {
    use crate::raw_fallback::{RawFallbackCause, RECOVERY_FRAMES};
    let mut s = session();
    for t in 1..=10 {
        assert!(!drilled_frame(&mut s, t, 30).0);
    }
    surveillance_inject_output_failure(&mut s, true);
    let (raw, frame) = drilled_frame(&mut s, 11, 30);
    assert!(raw);
    let withheld = ProductAvailability::Withheld(ProductUnavailableReason::TrackingFailed);
    assert_eq!(
        (frame.track_product, frame.ca_product),
        (withheld, withheld)
    );
    assert!(frame.tracks.is_empty() && frame.displayed > 0);
    assert!(frame
        .warnings
        .iter()
        .any(|w| w.starts_with(RAW_FAILURE_BANNER)));
    assert!(frame.track_loss.live_without_row > 0);
    let c = s.raw.counts();
    assert_eq!((c.build_faults, c.enters, c.frames_raw), (1, 1, 1));
    assert_eq!(
        s.raw.log().last().map(|l| l.cause),
        Some(RawFallbackCause::OutputUnbuildable)
    );
    let (raw, _) = drilled_frame(&mut s, 12, 30);
    assert!(raw);
    assert_eq!(s.raw.counts().build_faults, 2);
    assert_eq!(s.raw.log().len(), 1);
    surveillance_inject_output_failure(&mut s, false);
    for t in 13..13 + i64::from(RECOVERY_FRAMES) - 1 {
        assert!(drilled_frame(&mut s, t, 30).0, "frame {t}");
    }
    let (raw, frame) = drilled_frame(&mut s, 13 + i64::from(RECOVERY_FRAMES) - 1, 30);
    assert!(!raw);
    assert_eq!(frame.track_product, ProductAvailability::Available);
    assert!(!frame.tracks.is_empty());
}

/// Stats after `bump` has changed one counter of the zero stats.
fn moved(bump: impl FnOnce(&mut TrackerStats)) -> TrackerStats {
    let mut after = TrackerStats::default();
    bump(&mut after);
    after
}

// The detector reads the counters that say what became of a report: none moved is unexplained, and
// each one of them moving, taken or counted for a reason, is explained. The counters of other work
// (ticks, rows, tracks ended or confirmed, the offers) are no account.
// REQ: OA-DSP-146
#[test]
fn a_report_is_unexplained_only_when_no_counter_of_its_disposition_moved() {
    let before = TrackerStats::default();
    assert!(counters_unmoved(&before, &before));
    let explained: [fn(&mut TrackerStats); 18] = [
        |s| s.applied += 1,
        |s| s.started += 1,
        |s| s.refiltered += 1,
        |s| s.resyncs += 1,
        |s| s.duplicates += 1,
        |s| s.late_window += 1,
        |s| s.late_ring += 1,
        |s| s.time_held += 1,
        |s| s.time_future_dropped += 1,
        |s| s.init_implausible += 1,
        |s| s.init_window_expired += 1,
        |s| s.refused[s.refused.len() - 1] += 1,
        |s| s.jump_rejected += 1,
        |s| s.numerical_refused += 1,
        |s| s.capacity_refused += 1,
        |s| s.refused[0] += 1,
        |s| s.moves_internal_refused += 1,
        |s| s.moves_decision_rejected += 1,
    ];
    for (n, bump) in explained.into_iter().enumerate() {
        assert!(!counters_unmoved(&before, &moved(bump)), "counter {n}");
    }
    let no_account: [fn(&mut TrackerStats); 6] = [
        |s| s.offered += 1,
        |s| s.ticks += 1,
        |s| s.rows_computed += 1,
        |s| s.ended[0] += 1,
        |s| s.confirmed += 1,
        |s| s.alt_rejected += 1,
    ];
    for (n, bump) in no_account.into_iter().enumerate() {
        assert!(counters_unmoved(&before, &moved(bump)), "other counter {n}");
    }
}

/// The raw state after one answer for a report noted in a frame of the session's own clock.
fn answered(
    flags: (bool, bool),
    fusion: Option<bool>,
    after: &TrackerStats,
    silent_drop: bool,
) -> crate::raw_fallback::RawFallback {
    let mut raw = crate::raw_fallback::RawFallback::new(10);
    raw.begin_frame(SECOND_NS);
    if silent_drop {
        raw.set_injected_drop(1);
    }
    raw.note_report(A, (SECOND_NS, SECOND_NS, 0, 0));
    note_raw_answer(&mut raw, flags, fusion, &TrackerStats::default(), after);
    raw
}

fn unexplained_of(raw: &crate::raw_fallback::RawFallback) -> u32 {
    let mut raw = raw.clone();
    raw.evaluate(SECOND_NS, true);
    u32::try_from(raw.counts().unexplained).unwrap()
}

// note_raw_answer counts a report that moved nothing as unexplained, and does not count a report
// the tracker took or counted a reason for, one the drill made it refuse, one whose application
// failed (that is the fault already counted), one the fusion queued, or one it refused.
// REQ: OA-DSP-146
#[test]
fn the_answer_counts_a_silent_report_and_leaves_every_other_uncounted() {
    let none = TrackerStats::default();
    assert_eq!(
        unexplained_of(&answered((false, true), None, &none, false)),
        1
    );
    // Dropped silently by the drill: not offered to the tracker, nothing moved.
    assert_eq!(
        unexplained_of(&answered((true, true), None, &none, true)),
        1
    );
    // The drill's counted refusal (the full failure) is explained by the drill.
    assert_eq!(
        unexplained_of(&answered((true, true), None, &none, false)),
        0
    );
    // A tracker that panicked on it is the fault, not a shortfall.
    assert_eq!(
        unexplained_of(&answered((false, false), None, &none, false)),
        0
    );
    // Taken, and counted for a reason.
    let taken = moved(|s| s.applied += 1);
    let jump = moved(|s| s.jump_rejected += 1);
    assert_eq!(
        unexplained_of(&answered((false, true), None, &taken, false)),
        0
    );
    assert_eq!(
        unexplained_of(&answered((false, true), None, &jump, false)),
        0
    );
    // The fusion's own answer is read, whatever the counters did.
    for queued in [true, false] {
        assert_eq!(
            unexplained_of(&answered((false, true), Some(queued), &none, false)),
            0
        );
    }
}

/// One frame of `n` reports of other aircraft besides `A`, finished in the mode that withheld the
/// tracks for `reason`, as the runtime does.
fn withheld_frame(
    s: &mut Surveillance,
    t: i64,
    reason: ProductUnavailableReason,
) -> Result<SurveillanceFrame, String> {
    let time = t * SECOND_NS;
    surveillance_begin(s, time)?;
    let mut event = position(time, time, A, u64::try_from(t).unwrap() * 10);
    event.identity.flight_gufi = u128::from(A);
    surveillance_event(s, &event)?;
    surveillance_evaluate_tracking(s, time, false);
    surveillance_finish_with_visibility(s, None, false, Some(reason))
}

// A frame a mode withheld whose tracker output cannot be built keeps the mode's own reason: it is
// counted, the picture is not entered, and the session goes on to the next frame.
// REQ: OA-DSP-146
#[test]
fn a_withheld_mode_frame_that_cannot_be_built_keeps_its_reason_and_the_session_goes_on() {
    for reason in [
        ProductUnavailableReason::OperatorSelectedFlightDataOnly,
        ProductUnavailableReason::SurveillanceFeedUnavailable,
    ] {
        let mut s = session();
        withheld_frame(&mut s, 1, reason).expect("first frame");
        surveillance_inject_output_failure(&mut s, true);
        let frame = withheld_frame(&mut s, 2, reason).expect("a frame, not an error");
        let withheld = ProductAvailability::Withheld(reason);
        assert_eq!(
            (frame.track_product, frame.ca_product),
            (withheld, withheld)
        );
        let raw = s.raw.counts();
        assert_eq!(
            (raw.build_faults, raw.enters, raw.active),
            (1, 0, false),
            "{reason:?}"
        );
        assert!(s.raw.log().is_empty());
        assert!(frame.tracks.is_empty());
        surveillance_inject_output_failure(&mut s, false);
        withheld_frame(&mut s, 3, reason).expect("the next frame");
        assert_eq!(s.raw.counts().build_faults, 1);
    }
}

/// A frame as the runtime runs it, finished with the rows failing with `error`.
fn frame_failing_with(error: &'static str) -> (Result<SurveillanceFrame, String>, Surveillance) {
    let mut s = session();
    drilled_frame(&mut s, 1, 5);
    s.test_prepare_error = Some(error);
    let time = 2 * SECOND_NS;
    surveillance_begin(&mut s, time).expect("begin");
    let raw = surveillance_evaluate_tracking(&mut s, time, true);
    let reason = raw.then_some(ProductUnavailableReason::TrackingFailed);
    let result = surveillance_finish_with_visibility(&mut s, None, !raw, reason);
    (result, s)
}

// Only a lack of room steps down: lost work, a full table, a count that overflowed and the live
// identity budget. The invariants stay terminal with their own text, and the session is poisoned.
// REQ: OA-DSP-146
#[test]
fn only_capacity_and_overflow_failures_of_the_output_recover_and_the_rest_end_the_session() {
    for room in [
        "tracker output lost work",
        "current track capacity exhausted",
        "dropped track count overflow",
        "tracker live identity budget exceeded",
        "current tracker snapshot capacity exhausted",
    ] {
        let (result, s) = frame_failing_with(room);
        assert!(result.is_ok(), "{room}");
        assert_eq!(s.raw.log().last().and_then(|c| c.error), Some(room));
        assert!(!s.failed);
    }
    for broken in [
        "emitted row has no live track",
        "tracker snapshot contains future source evidence",
        "invalid tracker radius",
        "inconsistent tracker output columns",
    ] {
        let (result, s) = frame_failing_with(broken);
        assert_eq!(result.err().as_deref(), Some(broken));
        assert!(s.failed);
        assert_eq!(s.raw.counts().build_faults, 0);
    }
}

// The callsigns of the tracks survive a frame with no rows: the tracks are still there.
// REQ: OA-DSP-146
#[test]
fn an_unbuilt_frame_keeps_the_callsigns_of_the_tracks() {
    let mut s = session();
    for t in 1..=3 {
        drilled_frame(&mut s, t, 5);
    }
    surveillance_inject_output_failure(&mut s, true);
    let time = 4 * SECOND_NS;
    surveillance_begin(&mut s, time).expect("begin");
    let event = position(time, time, A, 400);
    surveillance_event(&mut s, &event).expect("event");
    // Evidence of the report just taken: a frame that built its rows would keep it, so would this.
    s.track_callsigns.insert(
        A,
        TrackCallsignEvidence {
            callsign: [b'A'; 8],
            source_ns: time,
        },
    );
    let raw = surveillance_evaluate_tracking(&mut s, time, true);
    surveillance_finish_with_visibility(
        &mut s,
        None,
        !raw,
        Some(ProductUnavailableReason::TrackingFailed),
    )
    .expect("finish");
    assert_eq!(s.raw.counts().build_faults, 1);
    assert_eq!(s.track_callsigns.len(), 1);
}

// The diagnostic names exactly the other counters that moved: one flag per counter, in the order of
// the names, and none for a disposition counter or the offers.
// REQ: OA-DSP-146
#[test]
fn the_diagnostic_flags_exactly_the_other_counters_that_moved() {
    let before = TrackerStats::default();
    assert!(other_counters_moved(&before, &before).iter().all(|&m| !m));
    for (at, name) in OTHER_COUNTER_NAMES.iter().enumerate() {
        let mut after = before;
        match *name {
            "ticks" => after.ticks += 1,
            "confirmed" => after.confirmed += 1,
            "moves_peak_active" => after.moves_peak_active += 1,
            "ended" => after.ended[0] += 1,
            "nis_n" => after.nis_n += 1,
            _ => continue,
        }
        let moved = other_counters_moved(&before, &after);
        let flagged: Vec<usize> = (0..moved.len()).filter(|&i| moved[i]).collect();
        assert_eq!(flagged, [at], "{name}");
    }
    let mut after = before;
    after.applied += 1;
    after.offered += 1;
    assert!(other_counters_moved(&before, &after).iter().all(|&m| !m));
}

// A report no disposition counter explained is reported with the other counters that moved for it,
// and a run with none says nothing; a silent drop of the drill is counted apart.
// REQ: OA-DSP-146
#[test]
fn the_report_names_the_counters_that_moved_for_the_unexplained_reports() {
    let raw = answered((false, true), None, &moved(|s| s.ticks += 1), false);
    assert_eq!(
        crate::scale_drill::unexplained_moved_line(&raw),
        "RAW FALLBACK unexplained reports moved these other counters: ticks 1\n"
    );
    let raw = answered(
        (false, true),
        None,
        &moved(|s| {
            s.confirmed += 1;
            s.ticks += 1;
        }),
        false,
    );
    assert_eq!(
        crate::scale_drill::unexplained_moved_line(&raw),
        "RAW FALLBACK unexplained reports moved these other counters: confirmed 1; ticks 1\n"
    );
    let raw = answered((false, true), None, &moved(|s| s.applied += 1), false);
    assert_eq!(crate::scale_drill::unexplained_moved_line(&raw), "");
    let raw = answered((true, true), None, &TrackerStats::default(), true);
    assert_eq!(crate::scale_drill::unexplained_moved_line(&raw), "");
    assert_eq!(raw.counts().dropped_silently, 1);
}

// The drill drops one report in N, counted exactly: 30 reports a frame, one in 2.
// REQ: OA-DSP-146
#[test]
fn the_partial_drill_counts_each_report_it_drops() {
    let mut s = session();
    surveillance_inject_partial_failure(&mut s, 2);
    for t in 1..=3 {
        drilled_frame(&mut s, t, 29);
    }
    let c = s.raw.counts();
    assert_eq!(c.dropped_silently, 45);
    assert_eq!(c.unexplained, 45);
}

// A frame the mode withheld whose output cannot be built holds the alerts as the raw picture does:
// the open conflict alert is neither closed nor lost.
// REQ: OA-DSP-146
#[test]
fn a_withheld_frame_that_cannot_be_built_holds_the_open_alerts() {
    let mut s = session();
    for t in 1..=6 {
        conflict_frame(&mut s, t, false);
    }
    assert_eq!(oa_ca::ca_open(&s.ca).len(), 1);
    surveillance_inject_output_failure(&mut s, true);
    for t in 7..=9 {
        let time = t * SECOND_NS;
        surveillance_begin(&mut s, time).expect("begin");
        for (k, address) in [A, A + 1].into_iter().enumerate() {
            let mut event = position(
                time,
                time,
                address,
                u64::try_from(t).unwrap() * 10 + k as u64,
            );
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("event");
        }
        surveillance_evaluate_tracking(&mut s, time, false);
        surveillance_finish_with_visibility(
            &mut s,
            None,
            false,
            Some(ProductUnavailableReason::OperatorSelectedFlightDataOnly),
        )
        .expect("finish");
        assert_eq!(oa_ca::ca_open(&s.ca).len(), 1, "second {t}");
    }
    assert_eq!(s.raw.counts().build_faults, 3);
}

// Each text of the failures that recover is the text the place that raises it produces, and no
// other text recovers: the list and the raising sites share one const each.
// REQ: OA-DSP-146
#[test]
fn each_recoverable_text_is_the_text_its_raising_site_produces() {
    use crate::surveillance::RECOVERABLE_BUILD_ERRORS;
    for text in RECOVERABLE_BUILD_ERRORS {
        assert_eq!(recoverable_build_error(text), Some(text));
    }
    assert_eq!(recoverable_build_error("invalid tracker radius"), None);
    assert_eq!(recoverable_build_error(""), None);
    // The raising sites, where one can be reached without a tracker.
    let mut latest = Vec::new();
    let mut rows = output_new(2);
    rows.t_ns.extend([5, 5]);
    rows.addr.extend([1, 2]);
    let full = index_current_rows(&mut latest, &rows, 5, 1, |_| false);
    let text = full.expect_err("one address too many");
    assert_eq!(recoverable_build_error(&text), Some(text.as_str()));
    let mut live = Vec::new();
    let text =
        index_live_tracks(&mut live, [(9, 90), (3, 30)].into_iter(), 1).expect_err("two over one");
    assert_eq!(recoverable_build_error(&text), Some(text.as_str()));
    let mut out = output_new(0);
    let text = append(&mut out, rate_row(0, 0.0, 0.0)).expect_err("no room");
    assert_eq!(recoverable_build_error(&text), Some(text.as_str()));
}

// The names of the other counters and the flags of them are one list: as long as the slots allow,
// each name once, and the ones the flags move for are the ones named.
// REQ: OA-DSP-146
#[test]
fn the_other_counter_names_are_one_list_with_the_flags() {
    assert!(OTHER_COUNTER_NAMES.len() <= crate::raw_fallback::MOVED_SLOTS);
    let mut sorted = OTHER_COUNTER_NAMES.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), OTHER_COUNTER_NAMES.len());
    let before = TrackerStats::default();
    let mut after = before;
    after.ended[0] += 1;
    let last = OTHER_COUNTER_NAMES.len() - 1;
    assert_eq!(OTHER_COUNTER_NAMES[last], "ended");
    assert!(other_counters_moved(&before, &after)[last]);
}

// A frame in a withheld mode whose output cannot be built holds the nets that read tracks as the raw
// picture does: both say the tracks are unavailable (maintenance) in the state table, and the open
// alert is counted as withheld, not closed.
// REQ: OA-DSP-146
#[test]
fn an_unbuilt_withheld_mode_frame_reports_the_nets_and_counts_the_withheld_alert() {
    let mut s = session();
    for t in 1..=6 {
        conflict_frame(&mut s, t, false);
    }
    assert_eq!(oa_ca::ca_open(&s.ca).len(), 1);
    surveillance_inject_output_failure(&mut s, true);
    let t = 7;
    let time = t * SECOND_NS;
    surveillance_begin(&mut s, time).expect("begin");
    for (k, address) in [A, A + 1].into_iter().enumerate() {
        let mut event = position(
            time,
            time,
            address,
            u64::try_from(t).unwrap() * 10 + k as u64,
        );
        event.identity.flight_gufi = u128::from(address);
        surveillance_event(&mut s, &event).expect("event");
    }
    surveillance_evaluate_tracking(&mut s, time, false);
    let frame = surveillance_finish_with_visibility(
        &mut s,
        None,
        false,
        Some(ProductUnavailableReason::OperatorSelectedFlightDataOnly),
    )
    .expect("a frame, not an error");
    let status = oa_safety::net::net_status(&s.states, &s.inhibits, NetId::ConflictAlert, time);
    assert_eq!(
        status.state,
        oa_safety::net::NetState::Unavailable {
            reason: Reason::Maintenance
        }
    );
    assert_eq!(frame.withheld_alerts, 1);
    assert!(frame.ca_closed.is_empty());
    assert_eq!(oa_ca::ca_open(&s.ca).len(), 1);
}

// The live-identity budget of the ground evidence: with the ground table full, a live set of exactly
// the budget prunes the table and takes the address, and one track more is the budget exceeded, a
// failure of room.
// REQ: OA-DSP-146
#[test]
fn the_ground_evidence_budget_is_exceeded_one_live_track_over_it_and_not_at_it() {
    let order = CausalOrder {
        source_ns: SECOND_NS,
        sequence: 1,
    };
    for (budget, over) in [(3, false), (2, true)] {
        let mut s = session();
        for t in 1..=5 {
            frame(&mut s, t, &[(A + 1, t), (A + 2, t)]);
        }
        assert_eq!(tracker_live_iter(s.trk()).count(), 3);
        s.profile.max_tracks = budget;
        // The table is full of addresses that are not live.
        s.ground_transitions.clear();
        for address in 0..budget {
            s.ground_transitions.insert(
                9_000 + u32::try_from(address).unwrap(),
                GroundCausality::default(),
            );
        }
        let result = update_position_causality(&mut s, A, order);
        if over {
            assert_eq!(result.err().as_deref(), Some(ERR_IDENTITY_BUDGET));
            assert_eq!(s.ground_transitions.len(), budget);
        } else {
            assert_eq!(result, Ok(()));
            assert!(s.ground_transitions.contains_key(&A));
            assert_eq!(s.ground_transitions.len(), 1);
        }
    }
}

// The session's list of the counters that account for a report and the fusion's mark are one list:
// for each counter, one moves exactly when the other does.
// REQ: OA-DSP-146
#[test]
fn the_sessions_disposition_list_and_the_fusions_mark_move_together() {
    let base = TrackerStats::default();
    let bumps: [fn(&mut TrackerStats); 24] = [
        |s| s.applied += 1,
        |s| s.started += 1,
        |s| s.refiltered += 1,
        |s| s.resyncs += 1,
        |s| s.duplicates += 1,
        |s| s.late_window += 1,
        |s| s.late_ring += 1,
        |s| s.time_held += 1,
        |s| s.time_future_dropped += 1,
        |s| s.init_implausible += 1,
        |s| s.init_window_expired += 1,
        |s| s.refused[0] += 1,
        |s| s.jump_rejected += 1,
        |s| s.numerical_refused += 1,
        |s| s.capacity_refused += 1,
        |s| s.moves_internal_refused += 1,
        |s| s.moves_decision_rejected += 1,
        |s| s.offered += 1,
        |s| s.ticks += 1,
        |s| s.rows_computed += 1,
        |s| s.ended[0] += 1,
        |s| s.confirmed += 1,
        |s| s.alt_rejected += 1,
        |s| s.moves_peak_active += 1,
    ];
    for (n, bump) in bumps.into_iter().enumerate() {
        let mut after = base;
        bump(&mut after);
        assert_eq!(
            counters_unmoved(&base, &after),
            oa_track::fusion::tracker_report_mark(&base)
                == oa_track::fusion::tracker_report_mark(&after),
            "counter {n}"
        );
    }
}
