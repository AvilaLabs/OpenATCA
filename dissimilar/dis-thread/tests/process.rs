//! The program itself: bytes in on standard input, the record stream out.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use dis_thread::oaf::{encode_frame, encode_payload, Report};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn report(addr: u32, t_ms: i64, lon_e7: i32) -> Report {
    Report {
        addr,
        lat_e7: 300_000_000,
        lon_e7,
        baro_ft: Some(35_000),
        vrate_fpm: Some(0),
        time_ms: t_ms,
        gs_tenth_kt: Some(4500),
        track_tenth: Some(900),
        stale: false,
        ground: false,
        source: 0,
        nic: Some(9),
        nac_p: Some(10),
        nac_v: Some(4),
        squawk: None,
    }
}

/// Two aircraft head-on 1.9 km apart, one frame a second for `seconds`.
fn stream(seconds: i64) -> Vec<u8> {
    let mut out = Vec::new();
    for s in 0..seconds {
        let t = 1_800_000_000_000 + s * 1000;
        // 231.5 m/s east is 23,993.5 in 1e-7 degree per second at 30 N.
        let a = report(0xa0_0001, t, -820_000_000 + (s * 23_994) as i32);
        let mut b = report(0xa0_0002, t + 7, -819_800_000 - (s * 23_994) as i32);
        b.track_tenth = Some(2700);
        out.extend(encode_frame(
            s as u64,
            t * 1_000_000,
            &encode_payload(&[a, b]),
        ));
    }
    out
}

fn spawn() -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_dis-thread"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

// Derivation: a pipe of 30 one-second frames gives a DIS2 header, one block per second ending in E,
// an open pair (the two aircraft are 1.9 km apart closing at 463 m/s, in conflict from the start of
// their confirmation), and a last Z line with the reason end_of_input; the process exits 0.
// REQ: OA-DIS-010
#[test]
fn a_pipe_in_gives_a_record_stream_out() {
    let mut child = spawn();
    child.stdin.take().unwrap().write_all(&stream(30)).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        format!("DIS2 dis-thread {}", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(lines.last().unwrap(), &"Z 1800000030000 end_of_input");
    let ends = lines.iter().filter(|l| l.starts_with("E ")).count();
    let begins = lines.iter().filter(|l| l.starts_with("B ")).count();
    assert_eq!((begins, ends), (30, 30));
    assert!(
        lines.iter().any(|l| l.starts_with("P a00001 a00002 ")),
        "{text}"
    );
    assert!(lines.iter().any(|l| l.starts_with("T a00001 ")));
}

// Derivation: 500 bytes of garbage and a frame with a changed byte between good frames are counted
// as discarded bytes in the health line, and the frames after them are still read: the stream has as
// many blocks as the clean one, less the one second whose frame was damaged.
// REQ: OA-DIS-011
#[test]
fn damaged_input_is_counted_and_skipped() {
    let clean = stream(20);
    let frames: Vec<&[u8]> = {
        let mut v = Vec::new();
        let mut at = 0;
        while at < clean.len() {
            let len = 40 + u32::from_le_bytes(clean[at + 32..at + 36].try_into().unwrap()) as usize;
            v.push(&clean[at..at + len]);
            at += len;
        }
        v
    };
    let mut bytes = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        if i == 5 {
            bytes.extend(std::iter::repeat_n(0x5a, 500));
        }
        let mut f = f.to_vec();
        if i == 8 {
            f[60] ^= 0xff;
        }
        bytes.extend(f);
    }
    let mut child = spawn();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let last_h = text.lines().rfind(|l| l.starts_with("H ")).unwrap();
    let discarded: u64 = last_h
        .split_whitespace()
        .find_map(|k| k.strip_prefix("bytes_discarded="))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(discarded, 500 + frames[8].len() as u64);
    let tracks_at_end = text.lines().filter(|l| l.starts_with("T ")).count();
    assert!(tracks_at_end > 20);
}

// Derivation: an input that goes quiet (the pipe stays open) still gets a heartbeat K line about
// each second of wall time, and the input age in it grows; closing the pipe ends the stream.
// REQ: OA-DIS-005
#[test]
fn a_quiet_input_still_gets_a_heartbeat() {
    let mut child = spawn();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&stream(5)).unwrap();
    stdin.flush().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let started = Instant::now();
    let mut ages = Vec::new();
    let mut line = String::new();
    while ages.len() < 2 && started.elapsed() < Duration::from_secs(10) {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if let Some(rest) = line.strip_prefix("K ") {
            let f: Vec<i64> = rest
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect();
            ages.push(f[1]);
        }
    }
    assert_eq!(ages.len(), 2, "no heartbeats");
    assert!(ages[1] > ages[0]);
    assert!(ages[0] >= 500);
    drop(stdin);
    child.wait().unwrap();
}

/// One frame of `n` reports of distinct aircraft at `t_ms`, to put 50 or more reports of a wrong
/// clock into a few frames.
fn crowd(seq: u64, t_ms: i64, n: u32) -> Vec<u8> {
    let reports: Vec<Report> = (0..n)
        .map(|i| report(0xb0_0000 + i, t_ms, -800_000_000 + i as i32 * 10_000))
        .collect();
    encode_frame(seq, t_ms * 1_000_000, &encode_payload(&reports))
}

// Derivation: 10 s of good frames, then 3 frames of 20 reports each (60 in a row) with a clock a day
// ahead, then 40 s of good frames, found by the poisoned-input drill of the recorded hour. The 50th
// report of the wrong clock moves the clock a day on (50 are counted as refused ahead, the last of
// them taken in); then the real time is behind the clock, 49 reports are refused as behind and the 50th
// moves the clock back. The stream ends with a cycle at the real time and the health line counts two
// rebases: the thread is not left silent a day ahead.
// REQ: OA-DIS-011
#[test]
fn a_clock_a_day_ahead_does_not_hold_the_thread_there() {
    let base = 1_800_000_000_000i64;
    let day = 86_400_000i64;
    let mut bytes = Vec::new();
    for s in 0..10 {
        bytes.extend(crowd(s as u64, base + s * 1000, 20));
    }
    for k in 0..3 {
        bytes.extend(crowd(100 + k as u64, base + day + 10_000 + k * 1000, 20));
    }
    for s in 10..50 {
        bytes.extend(crowd(200 + s as u64, base + s * 1000, 20));
    }
    let mut child = spawn();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let last_b: i64 = text
        .lines()
        .rfind(|l| l.starts_with("B "))
        .unwrap()
        .trim_start_matches("B ")
        .parse()
        .unwrap();
    assert!(last_b > base + 45_000 && last_b < base + day, "{last_b}");
    let h = text.lines().rfind(|l| l.starts_with("H ")).unwrap();
    let get = |key: &str| -> u64 {
        h.split_whitespace()
            .find_map(|k| k.strip_prefix(key))
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_eq!(get("clock_rebases="), 2);
    assert_eq!(get("refused_clock_ahead="), 50);
    assert!(get("refused_clock_behind=") >= 49);
}

// Derivation: three good frames, then a frame every 100 ms for 2.5 s of reports that are all refused
// (non-ICAO addresses), so frames arrive and no cycle is written. A heartbeat K line is still written
// about each second of wall time, with an input age under a second since frames keep coming.
// REQ: OA-DIS-005
#[test]
fn frames_that_give_no_cycle_still_get_a_heartbeat() {
    let mut child = spawn();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&stream(3)).unwrap();
    stdin.flush().unwrap();
    let out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        BufReader::new(out)
            .lines()
            .map(|l| l.unwrap())
            .collect::<Vec<String>>()
    });
    for i in 0..25 {
        std::thread::sleep(Duration::from_millis(100));
        let r = report(
            0x0100_0001 + i,
            1_800_000_100_000 + i64::from(i) * 1000,
            -810_000_000,
        );
        stdin
            .write_all(&encode_frame(
                900 + u64::from(i),
                r.time_ms * 1_000_000,
                &encode_payload(&[r]),
            ))
            .unwrap();
        stdin.flush().unwrap();
    }
    drop(stdin);
    let lines = reader.join().unwrap();
    child.wait().unwrap();
    let k: Vec<&String> = lines.iter().filter(|l| l.starts_with("K ")).collect();
    assert!(!k.is_empty(), "{lines:#?}");
    let age: i64 = k[0].split_whitespace().nth(2).unwrap().parse().unwrap();
    assert!((0..1000).contains(&age), "{age}");
}

// Derivation: with --min-h-m 1300 and --min-v-ft 300 the second line of the stream states those
// minima (1,300,000 mm, 300,000 thousandths of a foot) and the 120 s look-ahead; with none it states
// 5 NM and 1,000 ft. The two aircraft of the test stream start 1.9 km apart and pass each other
// at 463 m/s, inside both sets of minima, so both runs list the pair.
// REQ: OA-DIS-023
#[test]
fn the_minima_of_a_run_are_stated_in_its_second_line() {
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dis-thread"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&stream(30)).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let default = run(&[]);
    assert_eq!(default.lines().nth(1), Some("C 9260000 1000000 120000"));
    let narrow = run(&["--min-h-m", "1300", "--min-v-ft", "300"]);
    assert_eq!(narrow.lines().nth(1), Some("C 1300000 300000 120000"));
    for text in [&default, &narrow] {
        assert!(text.lines().any(|l| l.starts_with("P a00001 a00002 ")));
    }
}

// Derivation: a minimum outside what a run may be given (0.4 NM expressed as 740 m, or 100 ft) ends
// the process with an error and no stream; a value that is not a number is refused as usage.
// REQ: OA-DIS-023
#[test]
fn minima_outside_the_range_stop_the_process() {
    for args in [
        ["--min-h-m", "740"],
        ["--min-v-ft", "100"],
        ["--min-h-m", "x"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_dis-thread"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}
