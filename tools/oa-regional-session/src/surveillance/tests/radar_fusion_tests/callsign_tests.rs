//! What a report of an aircraft under radar fusion says of its callsign (OA-REG-098).
use super::*;

// Derivation: two reports in every second, the earlier with the callsign and the newest without.
// The one without says nothing, so the track is called by the earlier one, in the frame both are
// applied in.
// REQ: OA-REG-098
#[test]
fn with_radar_a_name_before_the_newest_report_of_its_frame_is_read() {
    let mut s = radar_session(false);
    for second in 1..=12 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        let mut early = calling(second, 0.0, Some(b"UAL101\0\0"));
        early.source_ns -= SECOND_NS / 2;
        early.sequence -= 1;
        for event in [early, calling(second, 0.0, None)] {
            surveillance_event(&mut s, &event).expect("position");
        }
        surveillance_finish(&mut s, None).expect("frame");
        if second >= 5 {
            let held = s.track_callsigns.get(&ADDRESS).map(|h| h.callsign);
            assert_eq!(held, Some(*b"UAL101\0\0"), "at {second} s");
        }
    }
}

/// What the track is called after an aircraft that says AAL123 for 10 s, one report of its
/// address from 1.7 km ahead at 40 s that says `other`, and then, the second of the two, reports
/// from its own path again, without a callsign.
fn called_around_a_move(other: Option<&[u8; 8]>) -> [Option<[u8; 8]>; 2] {
    let mut s = new_surveillance();
    let give = |s: &mut Surveillance, event: NormalizedEvent, second: i64| {
        surveillance_begin(s, second * SECOND_NS).expect("begin");
        surveillance_event(s, &event).expect("position");
        surveillance_finish(s, None).expect("frame");
    };
    for second in 1..=10 {
        give(&mut s, calling(second, 0.0, Some(b"AAL123\0\0")), second);
    }
    give(&mut s, calling(40, 0.02, other), 40);
    assert_eq!(tracker_stats(s.trk()).moves_unconfirmed, 1, "the move");
    let held = |s: &Surveillance| s.track_callsigns.get(&ADDRESS).map(|h| h.callsign);
    let moved = held(&s);
    for second in [41, 44] {
        give(&mut s, calling(second, 0.0, None), second);
    }
    assert_eq!(tracker_stats(s.trk()).moves_rolled_back, 1, "put back");
    [moved, held(&s)]
}

// Derivation: without radar, a move the track has not confirmed drops the name it held, so another
// transmitter on the address shows nothing of the first aircraft's flight; what that one says is
// the first name of the new place, and goes when the move is put back.
// REQ: OA-REG-085
#[test]
fn a_move_not_confirmed_and_its_rollback_drop_the_callsign() {
    assert_eq!(called_around_a_move(None), [None, None]);
    let other = called_around_a_move(Some(b"DAL202\0\0"));
    assert_eq!(other, [Some(*b"DAL202\0\0"), None]);
}

// Derivation: the reports of 1 to 10 s say nothing and that of 11 s says DAL202. A report of
// 10.5 s that says UAL101, received at 12 s, is older than what was read in an earlier frame: the
// name stays. Where that of 11 s says nothing too, no name is set by it.
// REQ: OA-REG-098
#[test]
fn with_radar_a_late_report_older_than_what_was_read_says_nothing_of_the_callsign() {
    for newest in [Some(b"DAL202\0\0"), None] {
        let mut s = radar_session(false);
        for second in 1..=12 {
            surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
            let event = if second == 12 {
                let mut late = calling(second, 0.0, Some(b"UAL101\0\0"));
                late.source_ns = 21 * SECOND_NS / 2;
                late
            } else {
                calling(second, 0.0, if second == 11 { newest } else { None })
            };
            surveillance_event(&mut s, &event).expect("position");
            surveillance_finish(&mut s, None).expect("frame");
        }
        let held = s.track_callsigns.get(&ADDRESS).map(|h| h.callsign);
        assert_eq!(held, newest.copied());
    }
}
