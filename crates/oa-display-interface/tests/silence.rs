//! The silence rule (`docs/interface/PRESENTATION_FRAME.md`, section 8): when a display must say
//! that its picture is not being updated, how old the last frame is, and what clears it.
#![allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod common;
use common::Rng;
use oa_display_interface::*;

const S: u64 = 1_000_000_000;

fn watch_with(sequence: u64, at_ns: u64, limit: Option<i64>) -> SilenceWatch {
    let mut w = SilenceWatch::default();
    assert!(silence_take(&mut w, at_ns, sequence, limit));
    w
}

// REQ: OA-DIF-046
#[test]
fn the_limit_is_the_frames_when_it_is_positive_and_under_five_seconds_and_five_seconds_otherwise() {
    // Derivation: the engine's frozen limit is 5 s by default and refuses a limit that is not
    // positive (OA-DSP-063), so a frame with no facts, or a limit of 0 or less, gives 5 s, and a
    // frame that gives 3 s gives 3 s. The frozen limit is about track updates and a facility may set
    // it above 5 s for slow sensors, but frames are published every second whatever the sensors do,
    // so a limit of 5 s or more (a large or corrupt value included) is held to 5 s: a frame can make
    // the limit tighter and never looser.
    assert_eq!(SILENCE_LIMIT_MAX_NS, 5 * S);
    assert_eq!(silence_limit_ns(None), 5 * S);
    assert_eq!(silence_limit_ns(Some(0)), 5 * S);
    assert_eq!(silence_limit_ns(Some(-1)), 5 * S);
    assert_eq!(silence_limit_ns(Some(i64::MIN)), 5 * S);
    assert_eq!(silence_limit_ns(Some(3_000_000_000)), 3 * S);
    assert_eq!(silence_limit_ns(Some(1)), 1);
    assert_eq!(silence_limit_ns(Some(5 * S as i64 - 1)), 5 * S - 1);
    assert_eq!(silence_limit_ns(Some(5 * S as i64)), 5 * S);
    assert_eq!(silence_limit_ns(Some(5 * S as i64 + 1)), 5 * S);
    assert_eq!(silence_limit_ns(Some(30 * S as i64)), 5 * S);
    assert_eq!(silence_limit_ns(Some(i64::MAX)), 5 * S);
}

// REQ: OA-DIF-046
#[test]
fn a_frame_that_gives_a_long_limit_does_not_switch_the_silence_off() {
    // Derivation: a frame that arrived at 2 s and gave 60 s, or i64::MAX, is live at 6.999999999 s
    // and silent at 7 s, 5 s after it, as a frame that gave nothing is.
    for given in [60 * S as i64, i64::MAX] {
        let w = watch_with(1, 2 * S, Some(given));
        assert_eq!(silence_of(&w, 7 * S - 1), Silence::Live);
        assert_eq!(silence_of(&w, 7 * S), Silence::Silent { age_ns: 5 * S });
        assert_eq!(
            silence_of(&w, 2_000 * S),
            Silence::Silent { age_ns: 1_998 * S }
        );
    }
}

// REQ: OA-DIF-046
#[test]
fn a_display_that_has_taken_no_frame_has_no_picture_and_says_so_apart_from_a_live_one() {
    // Derivation: with no frame there is no age to state, and no picture to mistake for live, so the
    // state is its own, whatever the time.
    let w = SilenceWatch::default();
    for now in [0, 1, 5 * S, u64::MAX] {
        assert_eq!(silence_of(&w, now), Silence::NoFrame);
    }
}

// REQ: OA-DIF-046
#[test]
fn the_picture_is_live_one_nanosecond_before_the_limit_and_silent_at_it_with_its_age() {
    // Derivation: "no new frame for the silence limit" is an age of the limit or more. A frame that
    // arrived at 7 s with the default limit is live at 11.999999999 s and silent at 12 s, age 5 s.
    let w = watch_with(10, 7 * S, None);
    assert_eq!(silence_of(&w, 7 * S), Silence::Live);
    assert_eq!(silence_of(&w, 12 * S - 1), Silence::Live);
    assert_eq!(silence_of(&w, 12 * S), Silence::Silent { age_ns: 5 * S });
    assert_eq!(
        silence_of(&w, 12 * S + 1),
        Silence::Silent { age_ns: 5 * S + 1 }
    );
    assert_eq!(silence_of(&w, 107 * S), Silence::Silent { age_ns: 100 * S });
}

// REQ: OA-DIF-046
#[test]
fn the_limit_of_the_last_frame_is_the_limit_used() {
    // Derivation: the limit is the last frame's `frozen_limit_ns`. A frame that gave 3 s makes the
    // display silent at 3 s; the next frame, that gave none, puts it back to 5 s.
    let mut w = watch_with(1, 0, Some(3 * S as i64));
    assert_eq!(silence_of(&w, 3 * S - 1), Silence::Live);
    assert!(matches!(silence_of(&w, 3 * S), Silence::Silent { .. }));
    assert!(silence_take(&mut w, 10 * S, 2, None));
    assert_eq!(silence_of(&w, 15 * S - 1), Silence::Live);
    assert!(matches!(silence_of(&w, 15 * S), Silence::Silent { .. }));
}

// REQ: OA-DIF-046
#[test]
fn a_repeated_sequence_is_not_a_new_frame_and_clears_nothing() {
    // Derivation: a frame with the sequence of the newest taken is a repeat. It is refused as new,
    // does not move the arrival (the age goes on from the first), and does not change the limit.
    let mut w = watch_with(7, 0, Some(2 * S as i64));
    assert!(!silence_take(&mut w, S, 7, Some(60 * S as i64)));
    assert!(!silence_take(&mut w, 100 * S, 7, None));
    assert_eq!(silence_of(&w, 100 * S), Silence::Silent { age_ns: 100 * S });
    assert_eq!(w, watch_with(7, 0, Some(2 * S as i64)));
}

// REQ: OA-DIF-046
#[test]
fn the_first_new_frame_clears_the_silence_and_a_lower_sequence_is_new_after_a_restart() {
    // Derivation: any frame whose sequence differs from the newest taken is new and clears at once.
    // An engine that restarted numbers its frames from 1 again, so 1 after 900 is new.
    let mut w = watch_with(900, 0, None);
    assert!(matches!(silence_of(&w, 9 * S), Silence::Silent { .. }));
    assert!(silence_take(&mut w, 9 * S, 1, None));
    assert_eq!(silence_of(&w, 9 * S), Silence::Live);
    assert_eq!(silence_of(&w, 14 * S - 1), Silence::Live);
    assert!(matches!(silence_of(&w, 14 * S), Silence::Silent { .. }));
}

// REQ: OA-DIF-046
#[test]
fn a_clock_read_before_the_arrival_is_live_with_no_overflow_at_the_extremes() {
    // Derivation: the age is now minus the arrival, saturating at 0; no pair of times panics.
    let w = watch_with(1, 50 * S, None);
    assert_eq!(silence_of(&w, 0), Silence::Live);
    let w = watch_with(1, u64::MAX, None);
    assert_eq!(silence_of(&w, 0), Silence::Live);
    assert_eq!(silence_of(&w, u64::MAX), Silence::Live);
    let w = watch_with(1, 0, Some(1));
    assert_eq!(
        silence_of(&w, u64::MAX),
        Silence::Silent { age_ns: u64::MAX }
    );
}

// REQ: OA-DIF-046
#[test]
fn a_decoded_frame_gives_its_sequence_and_the_limit_of_its_picture_facts() {
    // Derivation: `silence_take_frame` reads the sequence of the header and `frozen_limit_ns` of the
    // facts, and none when the frame has no facts.
    let mut frame = PresentationFrame::default();
    frame.header.sequence = 41;
    frame.facts = Some(PictureFacts {
        frozen_limit_ns: 2 * S as i64,
        ..PictureFacts::default()
    });
    let mut w = SilenceWatch::default();
    assert!(silence_take_frame(&mut w, 4 * S, &frame));
    assert_eq!((w.sequence, w.arrived_ns, w.limit_ns), (41, 4 * S, 2 * S));
    assert!(!silence_take_frame(&mut w, 5 * S, &frame));
    frame.header.sequence = 42;
    frame.facts = None;
    assert!(silence_take_frame(&mut w, 6 * S, &frame));
    assert_eq!(w.limit_ns, 5 * S);
}

// REQ: OA-DIF-046
#[test]
fn the_notice_states_the_age_to_a_tenth_rounded_down_with_its_message_number() {
    // Derivation: an age of 7.9999 s is 79 tenths, written 7.9; 5.0 s is 5.0; the engine writes its
    // frozen age the same way (`PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 5.0`).
    assert_eq!(silence_words(Silence::Live), None);
    let (msg, text) = silence_words(Silence::Silent { age_ns: 5 * S }).unwrap();
    assert_eq!(msg, 740);
    assert_eq!(
        text,
        "PICTURE NOT UPDATING - NO FRAME FOR 5.0 S - REPORT TO TECHNICIAN"
    );
    let (_, text) = silence_words(Silence::Silent {
        age_ns: 7_999_999_999,
    })
    .unwrap();
    assert!(text.contains("FOR 7.9 S"), "{text}");
    let (_, text) = silence_words(Silence::Silent {
        age_ns: 3_600 * S + 5 * S / 10,
    })
    .unwrap();
    assert!(text.contains("FOR 3600.5 S"), "{text}");
    let (_, text) = silence_words(Silence::Silent { age_ns: 1 }).unwrap();
    assert!(text.contains("FOR 0.0 S"), "{text}");
    let (_, text) = silence_words(Silence::Silent { age_ns: u64::MAX }).unwrap();
    assert!(text.contains("FOR 18446744073.7 S"), "{text}");
    let (msg, text) = silence_words(Silence::NoFrame).unwrap();
    assert_eq!((msg, text.as_str()), (741, SILENCE_NO_FRAME_WORDS));
    assert_eq!(SILENCE_ENTRY_MSG, 742);
    // Each text tells the controller what to do and is printable ASCII of at most a frame text.
    for text in [SILENCE_NO_FRAME_WORDS, SILENCE_ENTRY_WORDS] {
        assert!(text.len() <= TEXT_MAX && text.bytes().all(|b| (0x20..0x7F).contains(&b)));
    }
    assert!(SILENCE_NO_FRAME_WORDS.ends_with("REPORT TO TECHNICIAN"));
}

// REQ: OA-DIF-046
#[test]
fn the_state_follows_an_independent_model_over_random_arrivals_and_polls() {
    // Derivation: the model keeps every (time, sequence, limit) that arrived and reads the answer
    // from the last whose sequence differs from its predecessor's. 200 seeded runs of 300 steps.
    for seed in 1..=200u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut w = SilenceWatch::default();
        let mut now = 0u64;
        let mut model: Option<(u64, u64, u64)> = None; // sequence, arrival, limit
        for _ in 0..300 {
            now += rng.below(2 * S);
            if rng.below(3) == 0 {
                let sequence = rng.below(4);
                let limit =
                    [None, Some(0), Some(2 * S as i64), Some(9 * S as i64)][rng.below(4) as usize];
                let new = silence_take(&mut w, now, sequence, limit);
                let expect_new = model.is_none_or(|m| m.0 != sequence);
                assert_eq!(new, expect_new, "seed {seed}");
                if expect_new {
                    // The limit written out again, not read from the function under test.
                    let held = match limit {
                        Some(ns) if ns > 0 && ns < 5 * S as i64 => ns as u64,
                        _ => 5 * S,
                    };
                    model = Some((sequence, now, held));
                }
            }
            let expected = match model {
                None => Silence::NoFrame,
                Some((_, at, limit)) if now - at >= limit => Silence::Silent { age_ns: now - at },
                Some(_) => Silence::Live,
            };
            assert_eq!(silence_of(&w, now), expected, "seed {seed} at {now}");
        }
    }
}

/// One line of `docs/interface/vectors/silence.txt` applied to the rule, and what it gave.
fn run_vector(w: &mut SilenceWatch, line: &str) -> Option<String> {
    let (call, _) = line.split_once("=>").unwrap_or((line, ""));
    let words: Vec<&str> = call.split_whitespace().collect();
    match words[..] {
        ["reset"] => {
            *w = SilenceWatch::default();
            None
        }
        ["take", now, seq, limit] => {
            let limit = (limit != "-").then(|| limit.parse::<i64>().unwrap());
            let new = silence_take(w, now.parse().unwrap(), seq.parse().unwrap(), limit);
            Some(String::from(if new { "new" } else { "repeat" }))
        }
        ["late", now, late, seq, limit] => {
            let limit = (limit != "-").then(|| limit.parse::<i64>().unwrap());
            let (now, late) = (now.parse().unwrap(), late.parse().unwrap());
            let new = silence_take_late(w, now, late, seq.parse().unwrap(), limit);
            Some(String::from(if new { "new" } else { "repeat" }))
        }
        ["at", now] => Some(match silence_of(w, now.parse().unwrap()) {
            Silence::NoFrame => "noframe".to_owned(),
            Silence::Live => "live".to_owned(),
            Silence::Silent { age_ns } => format!("silent {age_ns}"),
        }),
        ["words", age] => Some(
            silence_words(Silence::Silent {
                age_ns: age.parse().unwrap(),
            })
            .unwrap()
            .1,
        ),
        _ => panic!("a line of the vectors the test does not know: {line}"),
    }
}

// REQ: OA-DIF-046
#[test]
fn the_vectors_a_display_checks_its_own_rule_against_give_the_states_they_state() {
    // Derivation: every line of the file with a result was written by hand from the rule (the
    // limit, the sequence, the age of the clock reading less the arrival) and not from this code;
    // the page of the bridge runs the same file against its own script (`test_silence.mjs`).
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/interface/vectors/silence.txt"),
    )
    .unwrap();
    let mut w = SilenceWatch::default();
    let mut checked = 0;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let got = run_vector(&mut w, line);
        if let Some((_, want)) = line.split_once("=>") {
            assert_eq!(got.as_deref(), Some(want.trim()), "{line}");
            checked += 1;
        }
    }
    assert!(checked >= 53, "{checked} results checked");
}
