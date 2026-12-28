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

// A log of rules 11 that holds a ground report is replayed under rules 12 and says so; one of rules
// 12, and one with no ground report, say nothing.
// REQ: OA-REG-136, OA-TRK-454
#[test]
fn a_replay_says_the_track_rule_changed_only_for_an_earlier_log_with_a_ground_report() {
    use crate::input_log::LogInput;
    use crate::scale_load::LoadVariant;
    use crate::scale_run::{centre_for, new_runtime, profile_for};
    use crate::session_rules::{HOLD_ENDS_CHANGED, PRESENT};
    let new = || new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
    for (number, grounded, said) in [(11, true, true), (11, false, false), (PRESENT, true, false)] {
        let name = format!("oa-hold-rule-{}-{number}-{grounded}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("run.oalog");
        let mut runtime = new();
        let model = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut log = crate::input_log_file::FileLog::create(&path, model).unwrap();
        log.apply_strict(&mut runtime, &LogInput::SessionRules { number })
            .unwrap();
        for second in 1..=3 {
            let receipt_ns = second * SECOND_NS;
            let mut events = vec![position(receipt_ns, receipt_ns, A, second as u64)];
            if grounded && second == 3 {
                events = vec![ground(receipt_ns, receipt_ns, A, 3)];
            }
            let batch = crate::ReceiptBatch {
                receipt_ns,
                source_clock_regressions: 0,
                events,
                route_text: Default::default(),
            };
            let stamp = crate::entry_audit::Stamp::default();
            log.apply_strict(&mut runtime, &LogInput::Step { batch, stamp })
                .unwrap();
        }
        assert_eq!(log.finish().stop, None);
        let msaw = crate::cli::MsawSource::Disabled;
        let text = crate::cli::replay_runtime_log(new(), &path, &msaw, None).unwrap();
        assert_eq!(
            text.contains(HOLD_ENDS_CHANGED),
            said,
            "{number} {grounded}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
