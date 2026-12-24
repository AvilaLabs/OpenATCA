//! The room of the table of ground records (OA-REG-022).
#![allow(clippy::unwrap_used)]
use super::*;

const A: u32 = 0x123456;
const B: u32 = 0x123457;

fn order(source_ns: i64) -> CausalOrder {
    CausalOrder {
        source_ns,
        sequence: 1,
    }
}

// A position makes the record its track lacks when the full table holds an address with no track, and
// goes without one when every record there is of a live track.
// REQ: OA-REG-022
#[test]
fn a_position_makes_room_among_the_ended_and_goes_without_a_record_when_there_is_none() {
    for (other, made) in [(0x99, true), (B, false)] {
        let mut s = new_surveillance();
        seed_confirmed_tracks(&mut s, &[A, B]).unwrap();
        s.profile.max_tracks = 1;
        s.ground_transitions = BTreeMap::from([(other, GroundCausality::default())]);
        update_position_causality(&mut s, A, order(3 * SECOND_NS));
        assert_eq!(s.ground_transitions.len(), 1);
        assert_eq!(s.ground_transitions.contains_key(&A), made);
    }
}

// A step back of the source clock drops the records and not the tracks: a ground report then is stale
// before the track's last report and used after it.
// REQ: OA-REG-022
#[test]
fn a_track_whose_record_was_dropped_takes_a_ground_report_later_than_its_last_report() {
    for (source, applied) in [(1, 0), (3, 1)] {
        let mut s = new_surveillance();
        seed_confirmed_tracks(&mut s, &[A]).unwrap();
        clear_after_time_step_back(&mut s);
        surveillance_begin(&mut s, 3 * SECOND_NS).unwrap();
        surveillance_event(&mut s, &ground(3 * SECOND_NS, source * SECOND_NS, A, 9)).unwrap();
        assert_eq!(s.ground_transitions_applied, applied);
        assert_eq!(s.ground_transitions_stale, 1 - applied);
        assert_eq!(s.ground_transitions_unmatched, 0);
    }
}
