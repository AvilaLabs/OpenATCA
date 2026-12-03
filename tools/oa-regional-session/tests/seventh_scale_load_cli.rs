//! `--input-response` of the scale-load tool: the exit code each way it can stop, as the caller
//! checks it (OA-REG-079).
#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args(args)
        .output()
        .expect("run the scale-load binary")
}

fn dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("oa-response7-{name}-{}", std::process::id()))
}

// REQ: OA-REG-079
#[test]
fn input_response_without_the_hold_limits_exits_two_naming_them() {
    let d = dir("nolimits");
    let result = run(&["--input-response", d.to_str().expect("utf8")]);
    assert_eq!(result.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("there are no defaults"), "{stderr}");
    assert!(!d.exists());
    // One limit alone is no better.
    let result = run(&[
        "--input-response",
        d.to_str().expect("utf8"),
        "--hold-efc-warn-s",
        "600",
    ]);
    assert_eq!(result.status.code(), Some(2));
}

// REQ: OA-REG-079
#[test]
fn input_response_into_an_existing_directory_exits_one() {
    let d = dir("exists");
    std::fs::create_dir_all(&d).expect("make");
    let result = run(&[
        "--input-response",
        d.to_str().expect("utf8"),
        "--hold-efc-warn-s",
        "600",
        "--hold-max-efc-ahead-s",
        "3600",
    ]);
    std::fs::remove_dir(&d).expect("clean");
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("input-response directory"), "{stderr}");
}

// REQ: OA-REG-079
#[test]
fn input_response_of_a_load_that_cannot_run_exits_one_and_leaves_no_directory() {
    let d = dir("oneaircraft");
    let result = run(&[
        "--input-response",
        d.to_str().expect("utf8"),
        "--hold-efc-warn-s",
        "600",
        "--hold-max-efc-ahead-s",
        "3600",
        "--aircraft",
        "1",
        "--seconds",
        "1",
        "--warmup",
        "0",
    ]);
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("run failed"), "{stderr}");
    assert!(!d.exists());
}
