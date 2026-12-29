// The pairing of key presses with pictures, on made-up times.

use super::*;

fn times(presses: &Presses) -> Vec<Option<u64>> {
    presses.presses.iter().map(time_us).collect()
}

// REQ: OA-REG-159
#[test]
fn a_press_is_shown_by_the_first_picture_begun_after_it() {
    let mut presses = Presses::new();
    // A picture is on its way when the key comes: its flip is not the key's.
    presses.picture_begins(true);
    presses.pressed(Kind::Echo, 1_000);
    presses.picture_shown(Some(5_000));
    assert_eq!(times(&presses), [None]);
    presses.picture_begins(true);
    presses.picture_shown(Some(21_000));
    assert_eq!(times(&presses), [Some(20_000)]);
    // A later picture does not move it.
    presses.picture_begins(true);
    presses.picture_shown(Some(40_000));
    assert_eq!(times(&presses), [Some(20_000)]);
}

// REQ: OA-REG-159
#[test]
fn an_entry_waits_for_its_answer_and_an_echo_does_not() {
    let mut presses = Presses::new();
    presses.pressed(Kind::Entry, 1_000);
    presses.pressed(Kind::Echo, 2_000);
    presses.picture_begins(false);
    presses.picture_shown(Some(10_000));
    assert_eq!(times(&presses), [None, Some(8_000)]);
    presses.picture_begins(true);
    presses.picture_shown(Some(30_000));
    assert_eq!(times(&presses), [Some(29_000), Some(8_000)]);
}

// REQ: OA-REG-159
#[test]
fn a_press_never_shown_and_one_shown_too_late_are_counted() {
    let mut presses = Presses::new();
    presses.pressed(Kind::Echo, 1_000);
    // No flip was made: the terminal was away.
    presses.picture_begins(true);
    presses.picture_shown(None);
    assert_eq!(times(&presses), [None]);
    presses.picture_begins(true);
    presses.picture_shown(Some(1_000 + SHOWN_WITHIN_US + 1));
    assert_eq!(times(&presses), [None]);
    presses.pressed(Kind::Echo, 9_000_000);
    presses.picture_begins(true);
    presses.picture_shown(Some(9_000_000 + SHOWN_WITHIN_US));
    assert_eq!(times(&presses), [None, Some(SHOWN_WITHIN_US)]);
    // Times of two clocks give a flip before its press: not a time.
    presses.pressed(Kind::Echo, 1_700_000_000_000_000);
    presses.picture_begins(true);
    presses.picture_shown(Some(9_900_000));
    assert_eq!(times(&presses).last(), Some(&None));
    assert!(presses.summary().contains("echo\t3\t1\t2\t"));
}

// REQ: OA-REG-159
#[test]
fn the_table_gives_median_nearest_rank_95th_and_worst_by_kind() {
    let mut presses = Presses::new();
    for n in 1..=20u64 {
        presses.pressed(Kind::Echo, n * 1_000_000);
        presses.picture_begins(true);
        presses.picture_shown(Some(n * 1_000_000 + n * 1_000));
    }
    assert!(presses
        .summary()
        .contains("echo\t20\t20\t0\t10.000\t19.000\t20.000\n"));
    assert!(presses.summary().contains("entry\t0\t0\t0\t-\t-\t-\n"));
    assert!(presses
        .report()
        .contains("\n1\techo\t1000000\t1001000\t1.000\n"));
}

// REQ: OA-REG-159
#[test]
fn only_a_press_that_draws_is_timed() {
    assert_eq!(kind_of(30, 0, 1), Some(Kind::Echo));
    assert_eq!(kind_of(14, 3, 2), Some(Kind::Echo));
    // Rubbed out to nothing, a shift key, and a key the console does not use.
    assert_eq!(kind_of(14, 1, 0), None);
    assert_eq!(kind_of(42, 3, 3), None);
    assert_eq!(kind_of(ENTER, 5, 0), Some(Kind::Entry));
}

// REQ: OA-REG-159
#[test]
fn the_file_is_new_and_only_a_device_session_takes_it() {
    let path = std::env::temp_dir().join(format!("oa-key-times-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut kept = KeyTimes::open(Some(&path)).map(|k| k.0).unwrap_or(None);
    assert!(KeyTimes::open(Some(&path)).is_err());
    let device = ConsoleMode::Device {
        drm: String::new(),
        tty: String::new(),
        connector: 0,
        input_device: String::new(),
        idle_limit_seconds: 60,
    };
    assert!(admit(Some(&path), &device).is_ok());
    assert!(admit(Some(&path), &ConsoleMode::Script(path.clone())).is_err());
    assert!(admit(None, &ConsoleMode::Script(path.clone())).is_ok());
    if let Some((_, presses)) = kept.as_mut() {
        presses.pressed(Kind::Entry, 5);
    }
    KeyTimes(kept).report();
    // seal-allow: read back the report this test wrote in the temporary directory
    let written = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(written.contains("\n1\tentry\t5\t-\tnot shown\n"));
    let _ = std::fs::remove_file(&path);
}
