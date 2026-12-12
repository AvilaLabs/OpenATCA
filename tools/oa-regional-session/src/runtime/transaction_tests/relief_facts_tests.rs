//! The relief briefing is of one moment (OA-FLT-067): the frame and the session it reads agree to
//! within a frame period and on the raw picture, or the offer is refused for the next frame.

use super::*;

/// `reports` position reports of distinct aircraft at `second`.
fn scans(second: i64, reports: i64) -> ReceiptBatch {
    let receipt_ns = second * surveillance::SECOND_NS;
    ReceiptBatch { route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events: (0..reports)
            .map(|i| {
                parse_event_line(&format!(
                    "v1\t{receipt_ns}\t{receipt_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK",
                    second * 100 + i,
                    0xabc + i
                ))
                .expect("valid synthetic report")
            })
            .collect(),
    }
}

fn scan(second: i64) -> ReceiptBatch {
    scans(second, 1)
}

fn runtime() -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.max_flights = 8192;
    runtime_with_profile_and_centre(profile, *b"ZAU\0")
}

const BRAVO: [u8; 8] = *b"BRAVO\0\0\0";

fn facts(runtime: &RegionalRuntime, frame: &RegionalFrame) -> Result<(), String> {
    regional_relief_facts(runtime, 1, BRAVO, &frame.surveillance).map(|_| ())
}

// Derivation: with no controller signed in, the facts fail on the position only once the moment
// check has passed, so the reason tells which check refused. A frame the session is at, and one
// the session is exactly one period past, pass it; two periods past is refused naming both times.
// REQ: OA-FLT-067
#[test]
fn a_frame_more_than_one_period_behind_the_session_is_refused() {
    let mut runtime = runtime();
    for second in 1..=2 {
        regional_step(&mut runtime, &scan(second)).expect("scan");
    }
    let frame = regional_step(&mut runtime, &scan(3)).expect("scan");
    let no_holder = "no controller is signed in at unit 1 to relieve; use SIGNIN";
    assert_eq!(facts(&runtime, &frame).unwrap_err(), no_holder);
    regional_step(&mut runtime, &scan(4)).expect("scan");
    assert_eq!(
        facts(&runtime, &frame).unwrap_err(),
        no_holder,
        "one period behind"
    );
    regional_step(&mut runtime, &scan(5)).expect("scan");
    assert_eq!(
        facts(&runtime, &frame).unwrap_err(),
        "the last frame is as of 000003 and the session is at 000005: wait for the next frame"
    );
}

// Derivation: the raw picture steps down in the first failed frame. The frame drawn before it, with
// the session one frame on and so within the period, is refused for the changed tracking state; the
// frame drawn as the raw picture is accepted against the session that is in it.
// REQ: OA-FLT-067
#[test]
fn a_raw_fallback_that_changed_between_the_frame_and_the_offer_is_refused() {
    let mut runtime = runtime();
    runtime.selected_mode = RegionalAutomationMode::Surveillance;
    for second in 1..=2 {
        regional_step(&mut runtime, &scan(second)).expect("scan");
    }
    let before = regional_step(&mut runtime, &scan(3)).expect("scan");
    assert!(!regional_raw_fallback(&runtime).counts().active);
    regional_inject_tracker_failure(&mut runtime, true);
    let raw = regional_step(&mut runtime, &scans(4, 8)).expect("scan");
    assert!(
        regional_raw_fallback(&runtime).counts().active,
        "the drill steps down in the first failed frame"
    );
    assert_eq!(
        facts(&runtime, &before).unwrap_err(),
        "the tracking state changed since the frame as of 000003: wait for the next frame"
    );
    assert_eq!(
        facts(&runtime, &raw).unwrap_err(),
        "no controller is signed in at unit 1 to relieve; use SIGNIN"
    );
}

// Derivation: exactly one period ahead passes and one nanosecond more does not; the raw picture
// must be the same on both sides.
// REQ: OA-FLT-067
#[test]
fn the_moment_check_holds_at_one_period_and_not_one_nanosecond_past() {
    let ok =
        |live, frame, live_raw, frame_raw| relief_moment_check(live, frame, live_raw, frame_raw);
    let frame = 3 * surveillance::SECOND_NS;
    assert!(ok(frame, frame, false, false).is_ok());
    assert!(ok(frame + RELIEF_FRAME_PERIOD_NS, frame, true, true).is_ok());
    assert!(ok(frame + RELIEF_FRAME_PERIOD_NS + 1, frame, false, false)
        .unwrap_err()
        .starts_with("the last frame is as of 000003 and the session is at 000004:"));
    assert!(ok(frame, frame, true, false).is_err());
    assert!(ok(frame, frame, false, true).is_err());
}
