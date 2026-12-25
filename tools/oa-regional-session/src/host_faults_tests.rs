#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

const SECOND: u64 = 1_000_000_000;

fn stamp(wall_ms: i64, monotonic_s: u64) -> Stamp {
    Stamp {
        wall_ms,
        monotonic_ns: monotonic_s * SECOND,
    }
}

// REQ: OA-REG-109
#[test]
fn the_picture_was_absent_from_the_last_logged_cutoff_to_the_first_new_one() {
    assert_eq!(absence_ms(stamp(10_000, 10), stamp(14_250, 0)), 4_250);
    // A wall clock stepped back across the restart gives a negative time, which is not published as one.
    assert_eq!(absence_ms(stamp(10_000, 10), stamp(7_000, 0)), -3_000);
}

// REQ: OA-REG-110
#[test]
fn a_clock_step_is_the_wall_clock_beyond_the_monotonic_clock_past_the_limit() {
    let before = stamp(100_000, 100);
    // One second later on both: no step.
    assert_eq!(clock_step_ms(before, stamp(101_000, 101)), 0);
    // Exactly the limit is not a step; one millisecond over it is.
    assert_eq!(
        clock_step_ms(before, stamp(101_000 + CLOCK_STEP_LIMIT_MS, 101)),
        0
    );
    assert_eq!(
        clock_step_ms(before, stamp(101_000 + CLOCK_STEP_LIMIT_MS + 1, 101)),
        CLOCK_STEP_LIMIT_MS + 1
    );
    assert_eq!(
        clock_step_ms(before, stamp(101_000 - CLOCK_STEP_LIMIT_MS, 101)),
        0
    );
    assert_eq!(
        clock_step_ms(before, stamp(101_000 - CLOCK_STEP_LIMIT_MS - 1, 101)),
        -(CLOCK_STEP_LIMIT_MS + 1)
    );
    // An hour forward and a day back.
    assert_eq!(clock_step_ms(before, stamp(3_701_000, 101)), 3_600_000);
    assert_eq!(
        clock_step_ms(before, stamp(101_000 - 86_400_000, 101)),
        -86_400_000
    );
}

// REQ: OA-REG-111
#[test]
fn a_frame_is_late_only_past_its_deadline() {
    assert_eq!(lateness_ms(5 * SECOND, 6 * SECOND), 0);
    // Under a millisecond past the deadline still counts as one millisecond late.
    assert_eq!(lateness_ms(5 * SECOND, 6 * SECOND + 1), 1);
    assert_eq!(lateness_ms(5 * SECOND, 6 * SECOND + 1_000_000), 1);
    assert_eq!(lateness_ms(5 * SECOND, 6 * SECOND + 1_000_001), 1);
    assert_eq!(lateness_ms(5 * SECOND, 6 * SECOND + 2_000_000), 2);
    assert_eq!(lateness_ms(5 * SECOND, 4 * SECOND), 0);
    assert_eq!(lateness_ms(0, u64::MAX), LATE_MAX_MS);
}

fn kinds(watch: &mut HostWatch, stamp: Stamp) -> Vec<(u8, i64)> {
    watch
        .before_cutoff(stamp)
        .into_iter()
        .flatten()
        .map(|n| (n.class, n.value))
        .collect()
}

// REQ: OA-REG-110
#[test]
fn a_run_with_a_steady_clock_writes_no_notice() {
    let mut watch = HostWatch::new();
    for s in 0..20u64 {
        assert!(kinds(&mut watch, stamp(1_000 * i64::try_from(s).unwrap(), s)).is_empty());
        watch.after_frame(s * SECOND, s * SECOND + SECOND / 2);
    }
}

// REQ: OA-REG-110
#[test]
fn a_step_between_two_cutoffs_is_written_once() {
    let mut watch = HostWatch::new();
    assert!(kinds(&mut watch, stamp(0, 0)).is_empty());
    assert_eq!(
        kinds(&mut watch, stamp(1_000 + 7_200_000, 1)),
        vec![(CLASS_CLOCK_STEP, 7_200_000)]
    );
    // The clock then runs steadily from its new reading: no second notice.
    assert!(kinds(&mut watch, stamp(2_000 + 7_200_000, 2)).is_empty());
    assert_eq!(
        kinds(&mut watch, stamp(3_000, 3)),
        vec![(CLASS_CLOCK_STEP, -7_200_000)]
    );
}

// REQ: OA-REG-109
#[test]
fn a_restarted_watch_writes_the_absence_first_and_once() {
    let mut watch = HostWatch::after_restart(stamp(50_000, 50), false);
    assert_eq!(
        kinds(&mut watch, stamp(61_500, 0)),
        vec![(CLASS_RESTARTED, 11_500)]
    );
    assert!(kinds(&mut watch, stamp(62_500, 1)).is_empty());
}

// REQ: OA-REG-109, OA-REG-110
#[test]
fn a_restart_across_a_wall_clock_stepped_back_says_so_and_publishes_no_negative_time() {
    let mut watch = HostWatch::after_restart(stamp(50_000, 50), false);
    assert_eq!(
        kinds(&mut watch, stamp(20_000, 0)),
        vec![(CLASS_RESTARTED, 0), (CLASS_CLOCK_STEP, -30_000)]
    );
}

// Derivation: the old run's log had stopped, so its picture went on after the last cutoff in the
// log for a time nothing holds. The time from that cutoff to the first of the new run is the most
// the picture can have been absent, and the notice says UP TO. With
// the wall clock stepped back between the two runs not even that is known.
// REQ: OA-REG-109, OA-REG-116
#[test]
fn a_restart_from_a_stopped_log_gives_the_absence_as_the_most_it_can_have_been() {
    for (now_ms, notices, says) in [
        (
            61_500,
            vec![(CLASS_RESTARTED_AT_MOST, 11_500)],
            "UP TO 11.5",
        ),
        (
            20_000,
            vec![(CLASS_RESTARTED_AT_MOST, 0), (CLASS_CLOCK_STEP, -30_000)],
            "UNKNOWN",
        ),
    ] {
        let mut watch = HostWatch::after_restart(stamp(50_000, 50), true);
        assert_eq!(kinds(&mut watch, stamp(now_ms, 0)), notices);
        assert!(kinds(&mut watch, stamp(now_ms + 1_000, 1)).is_empty());
        let mut held = HostFaults::default();
        let (class, value) = notices[0];
        held.apply(HostNotice { class, value }).unwrap();
        let (subject, text) = held.standing(0)[0].clone().unwrap();
        assert_eq!(subject, SUBJECT_RESTARTED);
        assert_eq!(
            text,
            format!("ENGINE RESTARTED - PICTURE ABSENT {says} S - REPORT TO TECHNICIAN")
        );
    }
}

// REQ: OA-REG-111
#[test]
fn a_late_frame_raises_the_notice_for_the_next_cutoff_and_three_on_time_frames_clear_it() {
    let mut watch = HostWatch::new();
    assert!(kinds(&mut watch, stamp(0, 0)).is_empty());
    // 250 ms past the deadline is published in steps of 100 ms: 300.
    watch.after_frame(0, SECOND + 250_000_000);
    assert_eq!(kinds(&mut watch, stamp(1_000, 1)), vec![(CLASS_LATE, 300)]);
    // The same lateness again is not written again.
    watch.after_frame(SECOND, 2 * SECOND + 250_000_000);
    assert!(kinds(&mut watch, stamp(2_000, 2)).is_empty());
    // A later one in a higher step is.
    watch.after_frame(2 * SECOND, 3 * SECOND + 900_000_000);
    assert_eq!(kinds(&mut watch, stamp(3_000, 3)), vec![(CLASS_LATE, 900)]);
    // Two on-time frames do not clear it; the third does.
    for round in 0..2u64 {
        watch.after_frame((3 + round) * SECOND, (3 + round) * SECOND + 10_000_000);
        assert!(kinds(
            &mut watch,
            stamp(4_000 + 1_000 * i64::try_from(round).unwrap(), 4 + round)
        )
        .is_empty());
    }
    watch.after_frame(5 * SECOND, 5 * SECOND + 10_000_000);
    assert_eq!(kinds(&mut watch, stamp(6_000, 6)), vec![(CLASS_LATE, 0)]);
    // And a late frame between on-time ones restarts the count.
    watch.after_frame(6 * SECOND, 7 * SECOND + 1_000_000);
    watch.after_frame(7 * SECOND, 7 * SECOND + 1_000_000);
    watch.after_frame(8 * SECOND, 8 * SECOND + 1_000_000);
    assert_eq!(kinds(&mut watch, stamp(9_000, 9)), vec![(CLASS_LATE, 100)]);
}

// REQ: OA-REG-109, OA-REG-110, OA-REG-111
#[test]
fn the_notices_are_the_words_of_their_messages_and_stand_as_long_as_they_should() {
    let mut held = HostFaults::default();
    assert!(!held.any());
    assert!(held.standing(0).iter().all(Option::is_none));
    held.apply(HostNotice {
        class: CLASS_RESTARTED,
        value: 12_345,
    })
    .unwrap();
    held.apply(HostNotice {
        class: CLASS_CLOCK_STEP,
        value: -3_600_000,
    })
    .unwrap();
    held.apply(HostNotice {
        class: CLASS_LATE,
        value: 300,
    })
    .unwrap();
    let t0 = 100 * i64::try_from(SECOND).unwrap();
    let shown = held.standing(t0);
    assert_eq!(
        shown[0].as_ref().unwrap(),
        &(
            SUBJECT_RESTARTED,
            "ENGINE RESTARTED - PICTURE ABSENT 12.3 S - REPORT TO TECHNICIAN".to_owned()
        )
    );
    assert_eq!(
        shown[1].as_ref().unwrap(),
        &(
            SUBJECT_CLOCK_STEP,
            "HOST CLOCK STEPPED BACK 3600.0 S - LOG TIMES NOT RELIABLE - REPORT TO TECHNICIAN"
                .to_owned()
        )
    );
    assert_eq!(
        shown[2].as_ref().unwrap(),
        &(
            SUBJECT_LATE,
            "PICTURE LATE 300 MS - REPORT TO TECHNICIAN".to_owned()
        )
    );
    // The restart and the step stand NOTICE_SHOWN_NS from the first frame, to the nanosecond;
    // the late notice until it is cleared.
    let last = t0 + NOTICE_SHOWN_NS - 1;
    let shown = held.standing(last);
    assert!(shown[0].is_some() && shown[1].is_some() && shown[2].is_some());
    let shown = held.standing(t0 + NOTICE_SHOWN_NS);
    assert!(shown[0].is_none() && shown[1].is_none() && shown[2].is_some());
    held.apply(HostNotice {
        class: CLASS_LATE,
        value: 0,
    })
    .unwrap();
    assert!(!held.any());
    held.apply(HostNotice {
        class: CLASS_CLOCK_STEP,
        value: 2_500,
    })
    .unwrap();
    assert!(held.standing(0)[1]
        .as_ref()
        .unwrap()
        .1
        .starts_with("HOST CLOCK STEPPED FORWARD 2.5 S"));
}

// Derivation: value 1 raises the status and it does not lapse with time; value 0 clears it.
// REQ: OA-REG-076
#[test]
fn a_next_file_that_could_not_be_made_stands_until_one_is() {
    let mut held = HostFaults::default();
    let notice = |value| HostNotice {
        class: CLASS_NEXT_FILE,
        value,
    };
    held.apply(notice(1)).unwrap();
    for now in [0, NOTICE_SHOWN_NS * 100] {
        let (subject, text) = held.standing(now)[8].clone().unwrap();
        assert_eq!(subject, SUBJECT_NEXT_FILE);
        assert_eq!(
            text,
            "INPUT LOG CANNOT START ITS NEXT FILE - REPORT TO TECHNICIAN"
        );
    }
    held.apply(notice(0)).unwrap();
    assert!(!held.any());
}

// REQ: OA-REG-109
#[test]
fn a_class_this_version_does_not_know_is_refused_by_name() {
    let mut held = HostFaults::default();
    let error = held
        .apply(HostNotice {
            class: 12,
            value: 1,
        })
        .unwrap_err();
    assert_eq!(error, "host notice of unknown class 12");
    assert!(!held.any());
}

// REQ: OA-REG-110
#[test]
fn a_step_is_published_to_a_tenth_of_a_second_whatever_the_jitter_of_the_two_reads() {
    let mut watch = HostWatch::new();
    kinds(&mut watch, stamp(0, 0));
    // An hour and 3 ms: the two clocks were read a few milliseconds apart.
    assert_eq!(
        kinds(&mut watch, stamp(1_000 + 3_600_003, 1)),
        vec![(CLASS_CLOCK_STEP, 3_600_000)]
    );
    // Rounded half away from zero, both ways.
    assert_eq!(rounded_step(1_250), 1_300);
    assert_eq!(rounded_step(1_249), 1_200);
    assert_eq!(rounded_step(-1_250), -1_300);
    assert_eq!(rounded_step(-1_249), -1_200);
}

// REQ: OA-REG-109, OA-REG-110, OA-REG-111
#[test]
fn a_host_notice_is_record_kind_44_of_one_byte_and_eight_and_reads_back() {
    use crate::input_log::{decode_input, encode_input, LogInput};
    for (class, value) in [
        (CLASS_RESTARTED, 11_500i64),
        (CLASS_CLOCK_STEP, -7_200_000),
        (CLASS_LATE, 0),
        (CLASS_LATE, i64::MAX),
        (CLASS_RESTARTED_AT_MOST, 11_500),
    ] {
        let (tag, body) = encode_input(&LogInput::HostNotice { class, value }).unwrap();
        assert_eq!(tag, 44);
        assert_eq!(body.len(), 9);
        assert_eq!(body[0], class);
        assert_eq!(body[1..], value.to_le_bytes());
        match decode_input(tag, &body).unwrap() {
            LogInput::HostNotice { class: c, value: v } => assert_eq!((c, v), (class, value)),
            other => panic!("{other:?}"),
        }
    }
    // A record short or long by a byte is refused.
    let (tag, body) = encode_input(&LogInput::HostNotice { class: 1, value: 1 }).unwrap();
    assert!(decode_input(tag, &body[..8]).is_err());
    let mut long = body;
    long.push(0);
    assert!(decode_input(tag, &long).is_err());
}

// REQ: OA-REG-109
#[test]
fn a_notice_of_an_unknown_class_in_a_log_is_refused_where_it_is_applied() {
    use crate::input_log::{apply_input, Evidence, LogInput};
    let model = crate::cli::synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut runtime = crate::runtime::regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        crate::surveillance::SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
    )
    .unwrap();
    let done = apply_input(
        &mut runtime,
        &LogInput::HostNotice {
            class: CLASS_CLOCK_STEP,
            value: 5_000,
        },
    );
    assert!(matches!(done.evidence, Evidence::Done(ref t) if t == "host notice 2 5000"));
    let refused = apply_input(&mut runtime, &LogInput::HostNotice { class: 0, value: 1 });
    assert!(
        matches!(refused.evidence, Evidence::Refused(ref t) if t == "host notice of unknown class 0")
    );
}

// Derivation: the step is 2^20 and the milliseconds since the last logged cutoff. The old engine
// showed 5 frames past its log, one a second, and died; the step is past them. The same log taken
// again after the engine that took over showed 30 more gives a higher number than any of those. A
// wall clock an hour back, or a log with no cutoff, leaves the 2^20.
// REQ: OA-REG-109
#[test]
fn a_frame_after_a_restart_is_numbered_past_every_frame_shown_before_it() {
    let last = Some(stamp(10_000, 10));
    let first_of = |now_ms| {
        let mut held = HostFaults::default();
        assert_eq!(held.frame_number(10), 10);
        let value = number_step(last, now_ms);
        let class = CLASS_FRAME_NUMBER;
        held.apply(HostNotice { class, value }).unwrap();
        assert!(!held.any(), "no status");
        held.frame_number(11)
    };
    let second = first_of(16_000);
    assert_eq!(second, 11 + (1 << 20) + 6_000);
    assert!(first_of(16_000 + 30_000) > second + 30);
    assert_eq!(first_of(10_000 - 3_600_000), 11 + (1 << 20));
    assert_eq!(number_step(None, 16_000), 1 << 20);
    // Steps add up, and one back is refused and changes nothing.
    let mut held = HostFaults::default();
    let step = |value| HostNotice {
        class: CLASS_FRAME_NUMBER,
        value,
    };
    held.apply(step(100)).unwrap();
    held.apply(step(7)).unwrap();
    assert!(held.apply(step(-1)).is_err());
    assert_eq!(held.frame_number(3), 110);
    // At the end of the number, 2^64 - 1, it goes on from 0, and each frame is new to a display.
    let mut held = HostFaults::default();
    held.apply(step(i64::MAX)).unwrap();
    held.apply(step(i64::MAX)).unwrap();
    let numbers = [1, 2, 3].map(|count| held.frame_number(count));
    assert_eq!(numbers, [u64::MAX, 0, 1]);
    let mut watch = oa_display_interface::SilenceWatch::default();
    for number in numbers {
        assert!(oa_display_interface::silence_take(
            &mut watch, 0, number, None
        ));
    }
    // Steps past the end add up the same way.
    held.apply(step(5)).unwrap();
    assert_eq!(held.frame_number(3), 6);
}

// Derivation: an engine begins with its cover taken to be whole, so whole cover is said by nothing and a
// loss by one notice, which stands past the 60 s of a restart notice until its end is said. A session
// started without a standby says that once, shows it for 60 s, and shows no fault at any time.
// REQ: OA-REG-140
#[test]
fn lost_cover_stands_until_it_is_back_and_a_session_without_a_standby_says_so_once() {
    let (mut watch, mut held) = (CoverWatch::default(), HostFaults::default());
    let mut frame = |at_s: i64, cover| {
        for notice in watch.before_cutoff(cover).into_iter().flatten() {
            held.apply(notice).unwrap();
        }
        let shown = held.standing(at_s * 1_000_000_000).into_iter().flatten();
        shown.map(|(subject, _)| subject).collect::<Vec<_>>()
    };
    let cover = |supervisor, standby| {
        Some(Cover {
            supervisor,
            standby,
        })
    };
    let (alone, none) = (SUBJECT_NO_SUPERVISOR, SUBJECT_NO_STANDBY);
    assert!(frame(1, Some(Cover::FULL)).is_empty());
    assert_eq!(frame(2, cover(true, false)), [none]);
    assert_eq!(frame(3, cover(false, false)), [alone, none]);
    assert_eq!(frame(500, cover(false, false)), [alone, none]);
    assert_eq!(frame(501, cover(false, true)), [alone]);
    assert!(frame(502, Some(Cover::FULL)).is_empty());

    let mut watch = CoverWatch::default();
    let said: Vec<_> = (0..3).flat_map(|_| watch.before_cutoff(None)).collect();
    assert_eq!(said.iter().flatten().count(), 1);
    let mut held = HostFaults::default();
    held.apply(said[0].unwrap()).unwrap();
    let text = "SESSION STARTED WITHOUT A STANDBY".to_owned();
    let last = NOTICE_SHOWN_NS - 1;
    for at in [0, last] {
        let shown: Vec<_> = held.standing(at).into_iter().flatten().collect();
        assert_eq!(shown, [(SUBJECT_WITHOUT_STANDBY, text.clone())]);
    }
    assert!(held.standing(last + 1).iter().all(Option::is_none));
    assert!(!held.any());
}

// Derivation: nothing lacks, so nothing is said. A chain that could not be carried is said without a count,
// since what is on it is not known, whatever was read of it before.
// REQ: OA-REG-142
#[test]
fn what_a_takeover_lacks_is_said_for_a_minute_and_nothing_when_nothing_lacks() {
    let chain = |unknown, fault: Option<&str>| crate::entry_chain_start::Carried {
        records: 5,
        unknown,
        fault: fault.map(str::to_owned),
    };
    let said = |lacking, chain, at| {
        let mut held = HostFaults::default();
        for notice in of_takeover(lacking, &chain).into_iter().flatten() {
            held.apply(notice).unwrap();
        }
        let _ = held.standing(0);
        let shown = held.standing(at).into_iter().flatten();
        shown.map(|(_, text)| text).collect::<Vec<_>>()
    };
    let lacking = "UPDATES MISSED AT THE ENGINE CHANGE - REPORT TO TECHNICIAN";
    let ahead = "3 AUDITED ENTRIES NOT IN FORCE AFTER THE ENGINE CHANGE - REPORT TO TECHNICIAN";
    let unread = "AUDIT RECORDS MAY BE MISSING AFTER THE ENGINE CHANGE - REPORT TO TECHNICIAN";
    let last = NOTICE_SHOWN_NS - 1;
    assert!(said(false, chain(0, None), 0).is_empty());
    assert_eq!(said(true, chain(3, None), last), [lacking, ahead]);
    assert_eq!(said(false, chain(3, Some("torn")), last), [unread]);
    assert!(said(true, chain(3, None), last + 1).is_empty());
}

// Derivation: a frame of the limit is sent and is not counted; each longer one is, and the count stands
// on the frames after until a minute has passed with none.
// REQ: OA-DIF-024
#[test]
fn the_frames_too_long_to_send_are_counted_for_the_displays() {
    let limit = oa_display_interface::MAX_FRAME_BYTES;
    let said = |held: &mut HostFaults, at| {
        let shown = held.standing(at).into_iter().flatten();
        shown.map(|(_, text)| text).collect::<Vec<_>>()
    };
    let words = |n| {
        [format!(
            "{n} PICTURES TOO LARGE TO SEND - REPORT TO TECHNICIAN"
        )]
    };
    let mut held = HostFaults::default();
    held.frame_made(limit);
    assert!(!held.any());
    held.frame_made(limit + 1);
    assert!(held.any());
    assert_eq!(said(&mut held, 0), words(1));
    held.frame_made(limit + 1);
    assert_eq!(said(&mut held, NOTICE_SHOWN_NS), words(2));
    held.frame_made(100);
    assert_eq!(said(&mut held, 2 * NOTICE_SHOWN_NS - 1), words(2));
    assert!(said(&mut held, 2 * NOTICE_SHOWN_NS).is_empty());
    assert!(!held.any());
}

// Derivation: the newest state of a session is 12 minutes old, then there is a new one. The line
// gives the age and stands until then. Written as bytes and read back it is the same, and with no
// line the bytes are those of the notices without it.
// REQ: OA-REG-156
#[test]
fn an_old_state_is_said_with_its_age_until_there_is_a_new_one() {
    let mut held = HostFaults::default();
    let bytes = |faults: &HostFaults| {
        let mut enc = oa_field_codec::Enc::new();
        host_faults_encode(faults, &mut enc);
        enc.bytes
    };
    let none = bytes(&held);
    let notice = |value| HostNotice {
        class: CLASS_STATE_OLD,
        value,
    };
    held.apply(notice(12)).unwrap();
    let (subject, text) = held.standing(0)[10].clone().unwrap();
    assert_eq!(subject, SUBJECT_STATE_OLD);
    assert_eq!(
        text,
        "SESSION STATE 12 MIN OLD - A RESTART WILL BE SLOW - REPORT TO TECHNICIAN"
    );
    assert!(held.any());
    let written = bytes(&held);
    let read = host_faults_decode(&mut oa_field_codec::Dec::new(&written)).unwrap();
    assert_eq!(read, held);
    held.apply(notice(0)).unwrap();
    assert!(held.standing(0)[10].is_none() && !held.any());
    assert_eq!(bytes(&held), none);
}
