//! The operated console's own setup: the surveillance centre it runs with, and a recording the
//! runtime refuses.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::run_script_session;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-core-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn example() -> String {
    fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap()
}

fn session(input_text: &str, steps: usize) -> (Result<(), String>, PathBuf) {
    let input = temp_path("input");
    let script = temp_path("script");
    let output = temp_path("out");
    fs::write(&input, input_text).unwrap();
    fs::write(&script, format!("{}QUIT\n", "NEXT\n".repeat(steps))).unwrap();
    let result = run_script_session(&input, &output, &ModelSource::Synthetic, &script, None);
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script);
    (result, output)
}

fn frame_text(output: &Path, number: usize) -> String {
    fs::read_to_string(output.join(format!("frame-{number:04}.txt"))).unwrap()
}

// REQ: OA-REG-078
#[test]
fn the_console_centre_puts_the_recorded_tracks_on_the_scope() {
    // Derivation: the example's two tracks sit at 41.0000000 N, 87.0000000 W and 41.0000000 N,
    // 86.9900000 W; the console centres its 180 nm scope at 41 N, 87 W, so both are drawn and
    // none is off screen once the first receipt group is past. A centre at 87 E would put
    // both about 8000 nm away.
    let (result, output) = session(&example(), 3);
    result.unwrap();
    for number in [2, 3] {
        let text = frame_text(&output, number);
        assert!(text.contains("drawn: 2,"), "frame {number}:\n{text}");
        assert!(text.contains("off_screen: 0,"), "frame {number}");
        assert!(text.contains("unprojectable: 0,"), "frame {number}");
    }
    let _ = fs::remove_dir_all(&output);
}

// REQ: OA-REG-078
#[test]
fn a_recording_the_runtime_refuses_stops_the_console_with_the_reason() {
    // Derivation: the example's last receipt is at 10 s. A group at 11.5 s is off the whole-second
    // grid of frames, so the runtime refuses that step before applying anything. One at 100 s is
    // after a gap of 90 s, and the console goes on with it.
    for (at, refusal) in [
        (
            11_500_000_000_i64,
            Err("frame receipt does not match the selected time resolution".to_owned()),
        ),
        (100_000_000_000, Ok(())),
    ] {
        let text = format!(
            "{}v1\t{at}\t{at}\t16\tFLIGHT\t{:032}\tABC101\tZAU1\tFLIGHT\tUNASSIGNED\n",
            example(),
            1
        );
        let (result, output) = session(&text, 12);
        assert_eq!(result, refusal);
        let _ = fs::remove_dir_all(&output);
    }
}
