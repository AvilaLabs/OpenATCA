//! The scale tool's command line, run as the real binary: which flags print which tables.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::process::Command;

const MEMORY_HEADER: &str = "# memory report";
const STAGES_HEADER: &str = "# stage times over the measured window, microseconds";

fn run(flags: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args([
            "--variant",
            "conus",
            "--aircraft",
            "50",
            "--seconds",
            "4",
            "--warmup",
            "4",
        ])
        .args(flags)
        .output()
        .expect("the binary starts");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn scale_cli_prints_a_table_only_for_the_flag_that_asks_for_it() {
    let (code, plain, _) = run(&[]);
    assert_eq!(code, 0);
    assert!(plain.contains("machine: "));
    assert!(!plain.contains(MEMORY_HEADER));
    assert!(!plain.contains(STAGES_HEADER));

    let (code, memory, _) = run(&["--memory"]);
    assert_eq!(code, 0);
    assert!(memory.contains(MEMORY_HEADER));
    assert!(!memory.contains(STAGES_HEADER));

    let (code, stages, _) = run(&["--stages"]);
    assert_eq!(code, 0);
    assert!(stages.contains(STAGES_HEADER));
    assert!(!stages.contains(MEMORY_HEADER));
    // The stage table needs the CA reference, which the flag turns on.
    assert!(stages.contains("CA cycle alone, on a CPU"));
    let (_, plain_ca, _) = run(&[]);
    assert!(!plain_ca.contains("CA cycle alone"));

    let (code, both, _) = run(&["--memory", "--stages"]);
    assert_eq!(code, 0);
    assert!(both.contains(MEMORY_HEADER));
    assert!(both.contains(STAGES_HEADER));
}

#[test]
fn scale_cli_refuses_an_unknown_flag_with_exit_code_two() {
    let (code, stdout, stderr) = run(&["--no-such-flag"]);
    assert_eq!(code, 2);
    assert!(!stdout.contains("machine: "));
    assert!(
        stderr.contains("usage")
            || stderr.contains("Usage")
            || stderr.contains("regional-scale-load")
    );
}
