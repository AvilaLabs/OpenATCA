//! Seventh-train mutant closers for the command line: the argument parser, the route options and
//! the metres reader (OA-FLT-062).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use std::ffi::OsString;

fn parsed(args: &[&str]) -> Result<Arguments, CliError> {
    arguments_from(args.iter().map(OsString::from))
}

fn usage(args: &[&str]) -> bool {
    matches!(parsed(args), Err(CliError::Usage))
}

const ROUTE: [&str; 10] = [
    "--route-limit-m",
    "1852.0005",
    "--route-raise-after",
    "3",
    "--route-clear-after",
    "2",
    "--route-max-gap-s",
    "90",
    "--route-work-cap",
    "40",
];

// REQ: OA-FLT-062
// Derivation: 1852.0005 m is 1852000 mm and the fourth decimal 5 rounds up: 1852001 mm.
#[test]
fn metres_are_read_to_the_millimetre_rounding_half_up() {
    for (text, mm) in [
        ("0", 0),
        ("7", 7_000),
        ("12.345", 12_345),
        ("0.123", 123),
        ("1.5", 1_500),
        ("1.05", 1_050),
        ("1.005", 1_005),
        ("1.0004", 1_000),
        ("1.0005", 1_001),
        ("0.9996", 1_000),
        ("1852.0005", 1_852_001),
        ("4294967.295", 4_294_967_295),
        ("00012", 12_000),
    ] {
        assert_eq!(metres_to_mm(text), Some(mm), "{text}");
    }
    // Digits past the range saturate rather than refuse, so the caller's range check names it.
    assert_eq!(
        metres_to_mm("99999999999999999999999"),
        Some(9_223_372_036_854_775_000)
    );
}

// REQ: OA-FLT-062
#[test]
fn metres_that_are_not_a_plain_decimal_are_refused() {
    for text in [
        "", ".", ".5", "1.", "1..5", "1.5.", "a", "x.5", "1.x", "1.5x", "+1", "-1", "1e3", " 1",
        "1 ", "1,5", "0x10", "nan", "inf",
    ] {
        assert_eq!(metres_to_mm(text), None, "{text:?}");
    }
}

fn set(flag: &str, value: &str) -> Result<RouteArgs, CliError> {
    let mut args = RouteArgs::default();
    args.set(flag, value)?;
    Ok(args)
}

// REQ: OA-FLT-062
// Derivation: the limit is a u32 of millimetres, so 4294967.295 m is the most and .296 is over.
// The counts are u8, u8, u32 and u16: 255 and 65535 fit, one more does not.
#[test]
fn each_route_value_is_taken_at_its_limit_and_refused_one_over() {
    assert_eq!(
        set("--route-limit-m", "4294967.295")
            .expect("most")
            .limit_mm,
        Some(u32::MAX)
    );
    assert!(matches!(
        set("--route-limit-m", "4294967.296"),
        Err(CliError::Runtime(m)) if m.contains("outside 0 to 4294967 m")
    ));
    for bad in ["-1", "-0", "nan", "NaN", "+inf", "inf"] {
        assert!(
            matches!(set("--route-limit-m", bad), Err(CliError::Runtime(_))),
            "{bad}"
        );
    }
    assert!(matches!(set("--route-limit-m", "1x"), Err(CliError::Usage)));
    assert_eq!(
        set("--route-raise-after", "255").expect("u8").raise_after,
        Some(255)
    );
    assert_eq!(
        set("--route-clear-after", "255").expect("u8").clear_after,
        Some(255)
    );
    assert_eq!(
        set("--route-max-gap-s", "4294967295").expect("u32").gap_s,
        Some(u32::MAX)
    );
    assert_eq!(
        set("--route-work-cap", "65535").expect("u16").work_cap,
        Some(65_535)
    );
    for (flag, over) in [
        ("--route-raise-after", "256"),
        ("--route-clear-after", "256"),
        ("--route-max-gap-s", "4294967296"),
        ("--route-work-cap", "65536"),
    ] {
        assert!(matches!(set(flag, over), Err(CliError::Usage)), "{flag}");
        assert!(matches!(set(flag, "-1"), Err(CliError::Usage)), "{flag}");
        assert!(matches!(set(flag, "x"), Err(CliError::Usage)), "{flag}");
    }
}

// REQ: OA-FLT-062
#[test]
fn a_repeated_route_value_is_refused() {
    for (flag, value) in [
        ("--route-limit-m", "1"),
        ("--route-raise-after", "1"),
        ("--route-clear-after", "1"),
        ("--route-max-gap-s", "1"),
        ("--route-work-cap", "1"),
    ] {
        let mut args = RouteArgs::default();
        args.set(flag, value).expect("first");
        assert!(
            matches!(args.set(flag, value), Err(CliError::Usage)),
            "{flag}"
        );
    }
}

// REQ: OA-FLT-062
#[test]
fn the_route_options_belong_to_a_run_alone() {
    fn run<'a>(extra: &[&'a str]) -> Vec<&'a str> {
        let mut v = vec!["run", "--input", "a", "--out", "b", "--snapshot", "s"];
        v.extend_from_slice(extra);
        v
    }
    let ok = parsed(&run(&ROUTE)).expect("a run takes the route options");
    assert_eq!(
        ok.options.route_conform.map(|s| s.limit_mm),
        Some(1_852_001)
    );
    // A stage and a replay of a log take none.
    let mut stage = vec!["stage", "--input", "a", "--out", "b"];
    stage.extend_from_slice(&ROUTE[..2]);
    assert!(usage(&stage));
    let mut replay = vec!["replay-log", "--snapshot", "s", "--input-log", "l"];
    replay.extend_from_slice(&ROUTE[..2]);
    assert!(usage(&replay));
    // A part of the five is refused by the setup, not read.
    assert!(parsed(&run(&ROUTE[..8])).is_err());
}

// REQ: OA-FLT-062
#[test]
fn a_repeated_option_is_refused_and_the_first_stands_otherwise() {
    fn with<'a>(extra: &[&'a str]) -> Vec<&'a str> {
        let mut v = vec!["stage", "--input", "a", "--out", "b"];
        v.extend_from_slice(extra);
        v
    }
    let ok = parsed(&with(&["--frame-size", "800x600"])).expect("one");
    assert_eq!(ok.options.display.frame_size, Some((800, 600)));
    assert!(usage(&with(&[
        "--frame-size",
        "800x600",
        "--frame-size",
        "1x1"
    ])));
    assert!(usage(&with(&["--frame-size", "0x600"])));
    assert!(usage(&with(&["--frame-size", "800x16385"])));
    assert!(parsed(&with(&["--frame-size", "16384x1"])).is_ok());
    assert!(usage(&with(&["--input", "c"])));
    assert!(usage(&with(&["--out", "c"])));
    assert!(usage(&with(&["--nothing"])));
}
