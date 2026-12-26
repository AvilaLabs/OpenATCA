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
