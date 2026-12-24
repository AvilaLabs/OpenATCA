#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! End-to-end run of the `oa-feed` binary on frames written by the Rust encoder (no Java).

use std::io::Write;
use std::process::{Command, Stdio};

use oa_feed::{encode_frame, FrameReader, HEADER_LEN, MAX_FRAME_LEN, TRAILER_LEN};

fn frames() -> Vec<u8> {
    let mut out = Vec::new();
    for seq in 0..20u64 {
        let payload = vec![b'p'; 10 + seq as usize];
        let mut v = vec![0u8; HEADER_LEN + payload.len() + TRAILER_LEN];
        let recv = 1_700_000_000_000_000_000 + seq as i64 * 100_000_000;
        encode_frame(&mut v, 1, 0, seq, recv, recv / 1_000_000 - 7, &payload).unwrap();
        out.extend(v);
    }
    out
}

/// The recorded frames with their monotonic time taken off: every frame must carry one, not
/// going back, and the rest of each frame is what the recorder was given.
fn without_mono(recorded: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; MAX_FRAME_LEN];
    let mut r = FrameReader::new(&mut buf).unwrap();
    assert_eq!(r.push(recorded), recorded.len());
    let mut out = Vec::new();
    let mut last = 0u64;
    while let Some(f) = r.next() {
        let f = f.unwrap();
        let mono = f
            .mono_ns()
            .expect("a recorded frame carries a monotonic time");
        assert!(mono >= last, "monotonic time went back");
        last = mono;
        let mut v = vec![0u8; HEADER_LEN + f.payload.len() + TRAILER_LEN];
        let n = encode_frame(
            &mut v,
            f.kind as u8,
            f.flags,
            f.seq,
            f.recv_unix_ns,
            f.jms_timestamp_ms,
            f.payload,
        )
        .unwrap();
        out.extend(&v[..n]);
    }
    assert!(r.finish().is_none());
    out
}

/// Runs the feed on `data` with `args`; its exit and what it said on standard error.
fn fed(args: &[&str], data: &[u8]) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_oa-feed"))
        .args(["--stdin", "--feed", "it"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A feed that refuses to start closes the pipe, and the write may fail.
    let _ = child.stdin.take().unwrap().write_all(data);
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), said)
}

// Derivation: a recorded feed has its start and its end on the chain beside the recording, not in it,
// and one with nowhere to record starts only when that is asked for, and says so both times. A chain whose last record a crash cut short is
// put right and goes on; one that is no chain is left as it is, and the feed is recorded all the same.
// REQ: OA-AUDIT-023
#[test]
fn a_feed_says_who_ran_it_on_a_chain_and_never_waits_for_one() {
    let dir = std::env::temp_dir().join(format!("oa-feed-it-audit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let (recording, chain) = (dir.join("rec"), dir.join("rec.audit"));
    let args = ["--record-raw", recording.to_str().unwrap()];
    let data = frames();
    let (ok, said) = fed(&args, &data);
    assert!(ok && !said.contains("NOT AUDITED"), "{said}");
    // seal-allow: reads back a file the test's own run wrote in its temp dir
    let mut bytes = std::fs::read(&chain).unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let start = text.find("FEED STARTED").unwrap();
    let end = text.find("FEED ENDED").unwrap();
    assert!(text[start..end].contains("\nstops_when_recording_fails\tno\n"));
    assert!(text[end..].contains("\nreason\tits source ended\n"));

    bytes.truncate(bytes.len() - 5);
    std::fs::write(&chain, &bytes).unwrap();
    let (ok, said) = fed(&args, &data);
    assert!(ok && !said.contains("NOT AUDITED"), "{said}");
    assert!(dir.join("rec.audit.torn").is_file());
    let end = oa_audit_log::shell::chain_end(&chain).unwrap();
    assert_eq!((end.verified.checkpoint.count, end.torn_bytes), (3, 0));

    std::fs::write(&chain, "no chain").unwrap();
    let (ok, said) = fed(&args, &data);
    assert!(ok, "{said}");
    assert!(said.contains("FEED STARTED NOT AUDITED"), "{said}");
    assert!(said.contains("FEED ENDED NOT AUDITED"), "{said}");
    // seal-allow: reads back a file the test's own run wrote in its temp dir
    assert_eq!(std::fs::read(&chain).unwrap(), b"no chain");

    let (ok, said) = fed(&[], &data);
    assert!(!ok && said.contains("--no-audit to go without"), "{said}");
    let (ok, said) = fed(&["--no-audit"], &data);
    assert!(ok, "{said}");
    assert_eq!(said.matches("--no-audit was given").count(), 2, "{said}");
    let named = dir.join("named.audit");
    let (ok, said) = fed(&["--audit", named.to_str().unwrap()], &data);
    assert!(ok && !said.contains("NOT AUDITED"), "{said}");
    // seal-allow: reads back a file the test's own run wrote in its temp dir
    let text = String::from_utf8_lossy(&std::fs::read(&named).unwrap()).into_owned();
    assert!(text.contains("\nrecording\tNOT RECORDED\n"));
    std::fs::remove_dir_all(&dir).unwrap();
}

// Derivation: a run that would leave no record of who started it is refused by name unless that is
// asked for, and asking for it beside a recording or a chain is a contradiction.
// REQ: OA-AUDIT-023
#[test]
fn a_feed_with_no_record_of_who_ran_it_has_to_be_asked_for() {
    let parse = |s: &str| oa_feed::cli::parse(&s.split(' ').map(String::from).collect::<Vec<_>>());
    for source in ["--stdin", "--env /x/f.env"] {
        let refused = parse(source).unwrap_err();
        assert!(refused.contains("--no-audit to go without"), "{refused}");
        assert!(parse(&format!("{source} --no-audit")).is_ok());
        for kept in ["--record /r", "--record-raw /r", "--audit /a"] {
            assert!(parse(&format!("{source} {kept}")).is_ok(), "{kept}");
            assert!(parse(&format!("{source} {kept} --no-audit")).is_err());
        }
    }
}

// REQ: OA-FEED-023, OA-FEED-026, OA-SEAL-014
#[test]
fn stdin_mode_records_verbatim_and_replay_agrees() {
    let dir = std::env::temp_dir().join(format!("oa-feed-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = frames();
    let bin = env!("CARGO_BIN_EXE_oa-feed");
    let mut child = Command::new(bin)
        .args(["--stdin", "--feed", "it", "--record-raw"])
        .arg(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&data).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let live = String::from_utf8(out.stdout).unwrap();
    assert!(
        live.contains("final t=") && live.contains("feed=it state=unknown msgs=20 "),
        "{live}"
    );
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    assert!(files[0].to_string_lossy().ends_with(".oaf"));
    assert_eq!(
        without_mono(&std::fs::read(&files[0]).unwrap()),
        data,
        "recording is the input, each frame with the recorder's monotonic time added"
    );
    let rep = Command::new(bin)
        .arg("replay")
        .arg(&files[0])
        .output()
        .unwrap();
    assert!(rep.status.success());
    // The count line (frames), printed once.
    let rerr = String::from_utf8_lossy(&rep.stderr);
    assert_eq!(
        rerr.matches("sealed-window rows dropped: 0").count(),
        1,
        "{rerr}"
    );
    let text = String::from_utf8(rep.stdout).unwrap();
    assert!(text.starts_with("replay files=1 bytes="), "{text}");
    assert!(
        text.contains("msgs=20 ") && text.contains("gaps=0 missing=0"),
        "{text}"
    );
    let again = Command::new(bin)
        .arg("replay")
        .arg(&files[0])
        .output()
        .unwrap();
    assert_eq!(
        text.as_bytes(),
        &again.stdout[..],
        "replay output is identical on every run"
    );
    std::fs::remove_dir_all(&dir).unwrap();
    let _ = std::fs::remove_file(dir.with_extension("audit"));
}

#[cfg(target_os = "linux")]
#[test]
fn stdin_can_sync_rotated_files_in_the_checked_directory() {
    let dir = std::env::temp_dir().join(format!("oa-feed-it-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let data = frames();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oa-feed"))
        .args(["--stdin", "--feed", "it-sync", "--record-raw"])
        .arg(&dir)
        .args(["--sync-closed-segments", "--rotate-bytes", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&data).unwrap();
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("sync_closed_segments_started=20 completed=20 failed=0"),
        "{stdout} {stderr}"
    );
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    assert_eq!(files.len(), 20);
    let mut recorded = Vec::new();
    for file in files {
        recorded.extend(std::fs::read(file).unwrap());
    }
    assert_eq!(without_mono(&recorded), data);
    std::fs::remove_dir_all(&dir).unwrap();
    let _ = std::fs::remove_file(dir.with_extension("audit"));
}

// REQ: OA-FEED-178
#[test]
fn duration_arguments_at_the_limit_run_and_above_it_are_refused_without_a_panic() {
    let bin = env!("CARGO_BIN_EXE_oa-feed");
    let run = |flag: &str, v: u64| {
        let mut child = Command::new(bin)
            .args(["--stdin", "--no-audit", flag, &v.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdin.take());
        child.wait_with_output().unwrap()
    };
    for (flag, limit) in [
        ("--duration", oa_feed::cli::MAX_DURATION_SECS),
        ("--summary-every", oa_feed::cli::MAX_SUMMARY_SECS),
    ] {
        let ok = run(flag, limit);
        assert!(ok.status.success(), "{flag} {limit}: {:?}", ok.status);
        for over in [limit + 1, u64::MAX] {
            let out = run(flag, over);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{flag} {over} was accepted");
            assert!(!err.contains("panicked"), "{flag} {over}: {err}");
            assert!(err.contains("at most"), "{flag} {over}: {err}");
        }
    }
}

// REQ: OA-FEED-031
#[test]
fn stdin_mode_records_compressed_and_replay_matches_the_raw_recording() {
    let base = std::env::temp_dir().join(format!("oa-feed-it-gz-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let data = frames();
    let bin = env!("CARGO_BIN_EXE_oa-feed");
    let mut outputs = Vec::new();
    for flag in ["--record", "--record-raw"] {
        let dir = base.join(&flag[2..]);
        let mut child = Command::new(bin)
            .args(["--stdin", "--feed", "it", flag])
            .arg(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&data).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let rep = Command::new(bin)
            .arg("replay")
            .arg(&files[0])
            .output()
            .unwrap();
        assert!(
            rep.status.success(),
            "{}",
            String::from_utf8_lossy(&rep.stderr)
        );
        outputs.push((files.remove(0), rep.stdout));
    }
    let (gz, gz_out) = &outputs[0];
    let (raw, raw_out) = &outputs[1];
    assert!(gz.to_string_lossy().ends_with(".oaf.gz"), "{gz:?}");
    assert!(raw.to_string_lossy().ends_with(".oaf"), "{raw:?}");
    let gz_bytes = std::fs::read(gz).unwrap();
    assert_eq!(&gz_bytes[..2], &[0x1f, 0x8b]);
    assert!(gz_bytes.len() < data.len());
    // The whole replay output, health summary included, is the same text.
    assert_eq!(
        String::from_utf8_lossy(gz_out),
        String::from_utf8_lossy(raw_out)
    );
    assert!(String::from_utf8_lossy(gz_out).contains("msgs=20 "));
    // The system gzip accepts the file and decodes it to the input.
    match Command::new("gzip").arg("-dc").arg(gz).output() {
        Ok(o) => {
            assert!(o.status.success());
            assert_eq!(without_mono(&o.stdout), data);
        }
        Err(e) => panic!("gzip is not installed: {e}"),
    }
    // A copy cut short, as a crash would leave it, replays and says so.
    let cut = base.join("cut.oaf.gz");
    std::fs::write(&cut, &gz_bytes[..gz_bytes.len() / 2]).unwrap();
    let rep = Command::new(bin).arg("replay").arg(&cut).output().unwrap();
    assert!(
        !rep.status.success(),
        "a truncated file is not a clean replay"
    );
    let text = String::from_utf8(rep.stdout).unwrap();
    assert!(text.contains("gzip truncated"), "{text}");
    assert!(text.contains("replay files=1 "), "{text}");
    std::fs::remove_dir_all(&base).unwrap();
}

// REQ: OA-SEAL-014
#[test]
fn replay_counts_bytes_after_the_window_gate() {
    // 2026-11-19T23:45:00Z in Unix nanoseconds, the start of the sealed window (widened).
    const FROM: i64 = 1_795_131_900_000_000_000;
    let frame = |i: u64, t: i64| {
        let mut buf = vec![0u8; HEADER_LEN + 1 + TRAILER_LEN];
        let n = encode_frame(&mut buf, 1, 0, i, t, 0, b"x").unwrap();
        buf[..n].to_vec()
    };
    let (a, b) = (frame(0, FROM - 1), frame(1, FROM));
    let mut all = a.clone();
    all.extend(&b);
    let mut sealed = 0u64;
    let rep = oa_feed::replay::replay_sources_counted(vec![&all[..]], &mut sealed).unwrap();
    assert_eq!((sealed, rep.bytes), (1, a.len() as u64));
}
