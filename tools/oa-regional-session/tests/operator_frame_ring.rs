//! The console's frame files are a ring of the newest 512 (row w2-66, OA-REG-097): a session of
//! more than 512 one-second frames runs to its end, the newest 512 frames stay as files and in the
//! manifest, and every older frame's manifest row is in `frames.log`, named by the manifest.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{run_script_session_with_files, ConsoleFiles};
use std::fs;
use std::path::PathBuf;

const BATCHES: u64 = 700;
const KEPT: u64 = 512;

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "oa-regional-console-ring-{label}-{}",
        std::process::id()
    ))
}

// REQ: OA-REG-097
#[test]
fn a_console_session_of_700_frames_keeps_the_newest_512_and_logs_the_rest() {
    let input = temp_path("input");
    let mut recording = String::from("OA-RS\t1\n");
    for second in 1..=BATCHES {
        let ns = second * 1_000_000_000;
        recording.push_str(&format!(
            "v1\t{ns}\t{ns}\t{second}\tSURVEILLANCE\t{:032x}\tABC101\tZAU1\tPOS\t410000000\t-870000000\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    fs::write(&input, recording).unwrap();
    let script = temp_path("script");
    fs::write(&script, "NEXT\n".repeat(BATCHES as usize) + "QUIT\n").unwrap();
    let output = temp_path("out");
    let _ = fs::remove_dir_all(&output);
    run_script_session_with_files(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script,
        None,
        None,
        &ConsoleFiles::default(),
    )
    .expect("the session runs past 512 frames");
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script);
    let manifest = fs::read_to_string(output.join("manifest.tsv")).unwrap();
    let frame_rows = manifest
        .lines()
        .filter(|l| l.starts_with("frame\t"))
        .count() as u64;
    assert_eq!(frame_rows, KEPT);
    let log = fs::read_to_string(output.join("frames.log")).unwrap();
    let logged = log.lines().count() as u64;
    assert_eq!(logged + frame_rows, BATCHES);
    let log_line = manifest
        .lines()
        .find(|l| l.starts_with("frames_log\tframes.log\t"))
        .expect("the manifest names the log");
    assert!(log_line.ends_with(&format!("\t{logged}")), "{log_line}");
    let on_disk = fs::read_dir(&output)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("frame-"))
        .count() as u64;
    assert_eq!(on_disk, 2 * KEPT);
    assert!(output.join(format!("frame-{BATCHES:04}.ppm")).exists());
    assert!(!output.join("frame-0001.ppm").exists());
    let _ = fs::remove_dir_all(&output);
}
