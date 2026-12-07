//! Seventh-train mutant closers for the console's option parser.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::operator::parse_args;

fn args(extra: &[&str]) -> Result<(), String> {
    let mut all: Vec<String> = [
        "--input",
        "i",
        "--out",
        "o",
        "--synthetic-model",
        "--script",
        "s",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    all.extend(extra.iter().map(|s| (*s).to_owned()));
    parse_args(&all).map(|_| ())
}

// REQ: OA-FLT-061
#[test]
fn each_hold_limit_is_taken_once_and_a_repeat_is_refused_by_name() {
    args(&["--hold-efc-warn-s", "1", "--hold-max-efc-ahead-s", "5"]).unwrap();
    for (flag, given) in [
        (
            "--hold-max-efc-ahead-s",
            [
                "--hold-efc-warn-s",
                "1",
                "--hold-max-efc-ahead-s",
                "5",
                "--hold-max-efc-ahead-s",
                "7",
            ],
        ),
        (
            "--hold-efc-warn-s",
            [
                "--hold-efc-warn-s",
                "1",
                "--hold-max-efc-ahead-s",
                "5",
                "--hold-efc-warn-s",
                "2",
            ],
        ),
    ] {
        assert_eq!(
            args(&given).unwrap_err(),
            format!("unknown, duplicated or misplaced option: {flag}; correct the option and start again")
        );
    }
}
