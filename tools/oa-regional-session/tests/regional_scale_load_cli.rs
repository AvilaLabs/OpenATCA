#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args(args)
        .output()
        .expect("run the scale-load binary")
}

// REQ: OA-REG-061
#[test]
fn an_unknown_flag_is_refused_with_the_usage_and_exit_code_two() {
    let result = run(&["--no-such-flag"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("usage"));
}

// REQ: OA-REG-061
#[test]
fn a_clip_flag_is_accepted_and_a_missing_clip_fails_the_run_with_exit_code_one() {
    let result = run(&["--clip", "/nonexistent/oa-no-such.clip"]);
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("run failed"), "stderr: {stderr}");
    assert!(!stderr.contains("usage"), "stderr: {stderr}");
}
