#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! The recorder under the file faults an unprivileged user can make (row w5-05, OA-FEED-051,
//! `docs/design/OS_FAULTS.md`): the real `oa-feed --stdin --record-raw` process is run with a file
//! size limit (`ulimit -f`, SIGXFSZ ignored so the write fails with EFBIG), with its directory
//! removed under it, and on a directory it cannot write. Each must be said, never dropped silently:
//! the recorder keeps its first error, counts the frames it did not save, deletes nothing and exits
//! non-zero. A truly full file system needs root and is the seam test of `shell/tests.rs`
//! (`a_failed_write_is_a_persistent_failed_state_with_a_count`).

use std::io::{Read, Write};
use std::process::{Command, Stdio};

use oa_feed::{encode_frame, HEADER_LEN, TRAILER_LEN};

const FRAMES: u64 = 200;
const PAYLOAD: usize = 400;

fn frames(count: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for seq in 0..count {
        let payload = vec![b'p'; PAYLOAD];
        let mut v = vec![0u8; HEADER_LEN + payload.len() + TRAILER_LEN];
        let recv = 1_700_000_000_000_000_000 + seq as i64 * 100_000_000;
        encode_frame(&mut v, 1, 0, seq, recv, recv / 1_000_000 - 7, &payload).unwrap();
        out.extend(v);
    }
    out
}

const SHELL: &str = "trap '' XFSZ; \
    if [ -n \"$OA_ULIMIT_F\" ]; then ulimit -f \"$OA_ULIMIT_F\" || exit 97; fi; \
    exec \"$@\"";

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-feed-faults-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the recorder on `data` under `ulimit_blocks` and returns what it printed and how it ended.
fn record(dir: &std::path::Path, data: &[u8], ulimit_blocks: Option<u64>) -> (String, String, i32) {
    let mut command = Command::new("sh");
    command
        .args(["-c", SHELL, "sh", env!("CARGO_BIN_EXE_oa-feed")])
        .args(["--stdin", "--feed", "it", "--record-raw"])
        .arg(dir)
        .env_remove("OA_ULIMIT_F")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(blocks) = ulimit_blocks {
        command.env("OA_ULIMIT_F", blocks.to_string());
    }
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // A recorder that stops reading closes the pipe: the write may fail, the drill reads the end.
    let _ = stdin.write_all(data);
    drop(stdin);
    let mut out = String::new();
    let mut err = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    let status = child.wait().unwrap();
    (out, err, status.code().unwrap_or(-1))
}

// REQ: OA-FEED-051
#[test]
fn a_file_size_limit_is_a_counted_failure_with_a_non_zero_exit_and_nothing_deleted() {
    let dir = scratch("fsize");
    let data = frames(FRAMES);
    // The real fault: RLIMIT_FSIZE of 16 KiB (32 blocks of 512 bytes) against about 90 KiB of frames.
    let (out, err, code) = record(&dir, &data, Some(32));
    let said = format!("{out}{err}");
    assert_ne!(code, 0, "{said}");
    assert!(said.contains("FAILED lost_frames="), "{said}");
    assert!(
        said.contains("File too large") || said.contains("file too large"),
        "{said}"
    );
    // The count is of what was not saved: every frame is either in the file or counted lost.
    let lost: u64 = said
        .split("lost_frames=")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap();
    let kept = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum::<u64>();
    assert!(kept > 0 && kept <= 16 * 1024, "{kept}");
    let frame_bytes = (HEADER_LEN + PAYLOAD + TRAILER_LEN) as u64;
    assert!(lost > 0 && lost < FRAMES, "{lost}");
    assert!(
        kept / (frame_bytes + 8) + lost >= FRAMES - 1,
        "kept {kept} lost {lost}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-FEED-051
#[test]
fn a_directory_removed_under_the_recorder_is_a_counted_failure_not_a_silent_drop() {
    let dir = scratch("removed");
    let data = frames(FRAMES);
    // Frames arrive one every 40 ms from a feeder the drill holds, so the recorder's own clock
    // passes several seconds while the directory goes at about one.
    let mut command = Command::new(env!("CARGO_BIN_EXE_oa-feed"));
    command
        .args(["--stdin", "--feed", "it", "--record-raw"])
        .arg(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let frame_len = data.len() / FRAMES as usize;
    for (n, frame) in data.chunks(frame_len).enumerate() {
        stdin.write_all(frame).unwrap();
        stdin.flush().unwrap();
        if n == 30 {
            // The real fault.
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    drop(stdin);
    let mut said = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    said.push_str(&err);
    let code = child.wait().unwrap().code().unwrap_or(-1);
    assert_ne!(code, 0, "{said}");
    assert!(said.contains("FAILED lost_frames="), "{said}");
    assert!(
        said.contains("removed while it was being written"),
        "{said}"
    );
}

// REQ: OA-FEED-051
#[test]
fn a_directory_that_cannot_be_written_refuses_the_recording_at_start() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("readonly");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (out, err, code) = record(&dir, &frames(3), None);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_ne!(code, 0, "{out}{err}");
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
