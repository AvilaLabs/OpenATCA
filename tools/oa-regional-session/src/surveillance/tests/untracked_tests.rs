//! A pair of two aircraft on Mode A code 1200 with no plan raises no conflict alert (OA-CA-078),
//! on the ADS-B path: every other pair of codes and plans keeps its alert, a code or a plan that
//! changes takes effect at the next cycle, and the left-out pairs are counted.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;

const A: u32 = 0x123456;
const B: u32 = 0x123457;
const VFR: u16 = 0o1200;

/// One frame at `second`: both aircraft reported, `codes[0]` for A and `codes[1]` for B (a report
/// without a code keeps the one held), the flight table holding a plan for each address in `plans`
/// (`None`: the frame is not told, as one outside the runtime).
fn scan(
    s: &mut Surveillance,
    second: i64,
    codes: [Option<u16>; 2],
    plans: Option<&[u32]>,
) -> SurveillanceFrame {
    let time = second * SECOND_NS;
    surveillance_begin(s, time).expect("begin scan");
    for (address, code) in [A, B].into_iter().zip(codes) {
        let mut event = position(time, time, address, u64::try_from(time).unwrap());
        event.identity.flight_gufi = u128::from(address);
        if let EventKind::Position { squawk, .. } = &mut event.kind {
            *squawk = code;
        }
        surveillance_event(s, &event).expect("position is admitted");
    }
    match plans {
        Some(held) => {
            surveillance_finish_with_plans(s, &|address| held.contains(&address)).expect("frame")
        }
        None => surveillance_finish(s, None).expect("frame"),
    }
}

/// `scan` for `seconds` 1 to `last`, the same codes and plans in each: the last frame, and the
/// pairs left out as untracked over all of them.
fn run(
    codes: [Option<u16>; 2],
    plans: Option<&[u32]>,
    last: i64,
) -> (SurveillanceFrame, u64, Surveillance) {
    let mut s = new_surveillance();
    let mut left_out = 0;
    let mut frame = None;
    for second in 1..=last {
        let f = scan(&mut s, second, codes, plans);
        left_out += f.ca_stats.untracked_pairs;
        frame = Some(f);
    }
    (frame.expect("a frame"), left_out, s)
}

// Derivation: both aircraft are 0 m apart and level, in conflict at every cycle that holds both
// confirmed tracks (from the second report). With no flight table told (`None`) the pair alerts
// whatever the codes, which is what a session outside the runtime does; told one with no plan,
// the pair of two held 1200s is counted at each cycle in conflict and opens nothing.
// REQ: OA-CA-078
#[test]
fn a_pair_on_code_1200_with_no_plan_raises_no_alert_and_is_counted() {
    let both = [Some(VFR), Some(VFR)];
    let (told, left_out, s) = run(both, Some(&[]), 8);
    assert!(told.ca_open.is_empty(), "{:?}", told.ca_open);
    assert_eq!(oa_ca::ca_open_len(&s.ca), 0);
    assert!(told.ca_closed.is_empty());
    assert!(left_out >= 4, "{left_out}");
    assert_eq!(told.ca_stats.untracked_pairs, 1);
    assert_eq!(told.ca_stats.in_conflict, 1);
    assert_eq!(oa_ca::ca_totals(&s.ca).untracked_pairs, left_out);
    // The same two aircraft with the flight table not told: an alert, nothing left out.
    let (not_told, left_out, _) = run(both, None, 8);
    assert_eq!(not_told.ca_open.len(), 1);
    assert_eq!((left_out, not_told.ca_stats.untracked_pairs), (0, 0));
}

// Every pair of codes but two held 1200s alerts, with and without a plan: a code that is another
// (a discrete one, 7000, an emergency one, 0000), or never reported, or reported on one aircraft
// alone.
// REQ: OA-CA-078
#[test]
fn a_pair_with_any_other_code_or_none_keeps_its_alert() {
    let others = [
        [Some(VFR), Some(0o2000)],
        [Some(0o2000), Some(VFR)],
        [Some(0o2000), Some(0o2000)],
        [Some(VFR), None],
        [None, Some(VFR)],
        [None, None],
        [Some(0o7000), Some(0o7000)],
        [Some(0o7700), Some(0o7700)],
        [Some(0o7600), Some(VFR)],
        [Some(0), Some(0)],
        [Some(0o1201), Some(0o1200)],
        [Some(0o1200), Some(0o0120)],
    ];
    for codes in others {
        let (frame, left_out, _) = run(codes, Some(&[]), 8);
        assert_eq!(frame.ca_open.len(), 1, "{codes:?}");
        assert_eq!(left_out, 0, "{codes:?}");
    }
}

// Two held 1200s with a plan held for either aircraft, or both, alert: a plan joined is a tracked
// target, and any plan that claims the address counts. A plan held for another address does not.
// REQ: OA-CA-078
#[test]
fn a_plan_for_either_aircraft_keeps_the_alert_of_two_aircraft_on_code_1200() {
    let both = [Some(VFR), Some(VFR)];
    for held in [&[A][..], &[B], &[A, B]] {
        let (frame, left_out, _) = run(both, Some(held), 8);
        assert_eq!(frame.ca_open.len(), 1, "{held:?}");
        assert_eq!(left_out, 0, "{held:?}");
    }
    for held in [&[0x654321_u32][..], &[0x123458, 0x123455]] {
        let (frame, left_out, _) = run(both, Some(held), 8);
        assert!(frame.ca_open.is_empty(), "{held:?}");
        assert!(left_out > 0, "{held:?}");
    }
}

// Derivation: a code is read at the cycle it is held. Both aircraft report 1200 from the start and
// the pair is left out; at the 6th second B reports 2000: the pair alerts at that cycle, and when B
// reports 1200 again at the 8th the alert is not extended and is not shown after the display hold
// of 3 s (`CA_DISPLAY_HOLD_NS`), kept open for its identity as any alert whose pair left conflict.
// REQ: OA-CA-078
#[test]
fn a_code_that_changes_takes_effect_at_the_next_cycle_in_both_directions() {
    let mut s = new_surveillance();
    for second in 1..=5 {
        let frame = scan(&mut s, second, [Some(VFR), Some(VFR)], Some(&[]));
        assert!(frame.ca_open.is_empty(), "{second}");
    }
    let changed = scan(&mut s, 6, [Some(VFR), Some(0o2000)], Some(&[]));
    assert_eq!(changed.ca_open.len(), 1);
    assert_eq!(changed.ca_stats.untracked_pairs, 0);
    let held = scan(&mut s, 7, [Some(VFR), None], Some(&[]));
    assert_eq!(held.ca_open[0].ticks_conflict, 2, "B's 2000 is still held");
    let back = scan(&mut s, 8, [Some(VFR), Some(VFR)], Some(&[]));
    assert_eq!(back.ca_stats.untracked_pairs, 1);
    assert_eq!(back.ca_open.len(), 1, "open for its identity");
    assert_eq!(back.ca_open[0].ticks_conflict, 2, "and not extended");
    // The alert is on the scope while the pair is in conflict and 3 s after; it is not past that.
    let shown = |frame: &SurveillanceFrame, second: i64| {
        frame
            .ca_open
            .iter()
            .filter(|alert| ca_alert_shown(alert, second * SECOND_NS))
            .count()
    };
    assert_eq!(shown(&held, 7), 1);
    assert_eq!(shown(&back, 8), 1);
    let later = scan(&mut s, 12, [Some(VFR), Some(VFR)], Some(&[]));
    assert!(later.ca_open.is_empty(), "off the scope");
    assert_eq!(shown(&later, 12), 0);
    let open = oa_ca::ca_open(&s.ca);
    assert_eq!(
        (open.len(), open[0].ticks_conflict),
        (1, 2),
        "still open, not extended"
    );
}

// Derivation: a plan that joins at the 5th second makes the pair alert at that cycle, and one that
// is gone again at the 8th leaves the pair out from then on, the alert it opened held and not
// extended.
// REQ: OA-CA-078
#[test]
fn a_plan_that_joins_in_the_encounter_takes_effect_at_the_next_cycle() {
    let mut s = new_surveillance();
    let both = [Some(VFR), Some(VFR)];
    for second in 1..=4 {
        let frame = scan(&mut s, second, both, Some(&[]));
        assert!(frame.ca_open.is_empty(), "{second}");
    }
    let joined = scan(&mut s, 5, both, Some(&[A]));
    assert_eq!(joined.ca_open.len(), 1);
    assert_eq!(joined.ca_stats.untracked_pairs, 0);
    let still = scan(&mut s, 6, both, Some(&[A]));
    assert_eq!(still.ca_open[0].ticks_conflict, 2);
    let gone = scan(&mut s, 7, both, Some(&[]));
    assert_eq!(gone.ca_stats.untracked_pairs, 1);
    assert_eq!(gone.ca_open[0].ticks_conflict, 2, "not extended");
}

// Derivation: a code counts when it was given within 36 s of the cycle (the age the fusion gives a
// code in its own decisions), inclusive, and not beyond. A report without a code keeps the held one
// and does not renew it: the code is given once at the first second, the pair is left out through
// the 37th, and at the 38th (37 s after) the code is unknown and the pair alerts.
// REQ: OA-CA-078
#[test]
fn a_code_not_reported_for_over_36_s_is_unknown_and_the_pair_alerts() {
    let mut s = new_surveillance();
    let first = scan(&mut s, 1, [Some(VFR), Some(VFR)], Some(&[]));
    assert!(first.ca_open.is_empty());
    for second in 2..=37 {
        let frame = scan(&mut s, second, [None, None], Some(&[]));
        assert!(frame.ca_open.is_empty(), "{second}");
        assert_eq!(
            frame.ca_stats.untracked_pairs,
            u64::from(second >= 2),
            "{second}"
        );
    }
    let old = scan(&mut s, 38, [None, None], Some(&[]));
    assert_eq!(old.ca_open.len(), 1);
    assert_eq!(old.ca_stats.untracked_pairs, 0);
    // One aircraft's code renewed and the other's not: the pair alerts.
    let mut s = new_surveillance();
    scan(&mut s, 1, [Some(VFR), Some(VFR)], Some(&[]));
    for second in 2..=37 {
        scan(&mut s, second, [Some(VFR), None], Some(&[]));
    }
    let frame = scan(&mut s, 38, [Some(VFR), None], Some(&[]));
    assert_eq!(frame.ca_open.len(), 1);
}

// Derivation: the 1200 pair is left out only for the pair: a third aircraft close to both, with a
// plan, alerts with each of them, and the two 1200s still do not alert with each other.
// REQ: OA-CA-078
#[test]
fn only_the_pair_of_two_untracked_aircraft_is_left_out_not_the_aircraft() {
    let mut s = new_surveillance();
    let third = 0x123458;
    let mut frame = None;
    for second in 1..=8 {
        let time = second * SECOND_NS;
        surveillance_begin(&mut s, time).expect("begin");
        for address in [A, B, third] {
            let mut event = position(time, time, address, u64::try_from(time).unwrap());
            event.identity.flight_gufi = u128::from(address);
            if let EventKind::Position { squawk, .. } = &mut event.kind {
                *squawk = Some(VFR);
            }
            surveillance_event(&mut s, &event).expect("position is admitted");
        }
        frame = Some(
            surveillance_finish_with_plans(&mut s, &|address| address == third).expect("frame"),
        );
    }
    let frame = frame.expect("a frame");
    let mut pairs: Vec<(u32, u32)> = frame.ca_open.iter().map(|a| (a.addr_a, a.addr_b)).collect();
    pairs.sort_unstable();
    assert_eq!(pairs, vec![(A, third), (B, third)]);
    assert_eq!(frame.ca_stats.untracked_pairs, 1);
}
