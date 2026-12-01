#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! `frames_in_window` and the `oa-feed slice` command: the window is half-open, the copy is
//! byte for byte, a damaged input or an inverted window is refused.

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use oa_feed::{
    encode_frame, frames_in_window, windows_overlap, WindowCounts, HEADER_LEN, TRAILER_LEN,
};

const S: i64 = 1_000_000_000;

/// One frame of kind message received at `recv_ns`, with a payload that names `seq`.
fn frame(seq: u64, recv_ns: i64) -> Vec<u8> {
    let payload = vec![b'a' + u8::try_from(seq % 26).unwrap(); 5 + usize::try_from(seq).unwrap()];
    let mut v = vec![0u8; HEADER_LEN + payload.len() + TRAILER_LEN];
    let n = encode_frame(&mut v, 1, 0, seq, recv_ns, recv_ns / 1_000_000, &payload).unwrap();
    v.truncate(n);
    v
}

/// Frames received at 10 s, 11 s, 12 s and 13 s.
fn stream() -> Vec<Vec<u8>> {
    (0..4)
        .map(|i| frame(i, (10 + i64::try_from(i).unwrap()) * S))
        .collect()
}

fn cut(data: &[u8], from_ns: i64, to_ns: i64) -> std::io::Result<(WindowCounts, Vec<u8>)> {
    let mut out = Vec::new();
    frames_in_window(&mut Cursor::new(data), &mut out, from_ns, to_ns).map(|c| (c, out))
}

// REQ: OA-FEED-194
#[test]
fn the_window_includes_its_start_and_excludes_its_end() {
    let f = stream();
    let data = f.concat();
    // [11 s, 13 s): the frame at 11 s is in, the frame at 13 s is not.
    let (c, out) = cut(&data, 11 * S, 13 * S).unwrap();
    assert_eq!(out, [f[1].clone(), f[2].clone()].concat());
    let bytes = (f[1].len() + f[2].len()) as u64;
    assert_eq!(
        c,
        WindowCounts {
            read: 4,
            kept: 2,
            bytes
        }
    );
    // One nanosecond either side of each edge.
    let (c, _) = cut(&data, 11 * S + 1, 13 * S).unwrap();
    assert_eq!(c.kept, 1);
    let (c, _) = cut(&data, 11 * S, 13 * S - 1).unwrap();
    assert_eq!(c.kept, 2);
    let (c, _) = cut(&data, 11 * S, 13 * S + 1).unwrap();
    assert_eq!(c.kept, 3);
    // The whole stream, and the byte count is the stream's length.
    let (c, out) = cut(&data, 0, 100 * S).unwrap();
    assert_eq!((c.kept, c.bytes, out), (4, data.len() as u64, data));
}

// REQ: OA-FEED-194
#[test]
fn an_empty_window_copies_nothing_and_an_inverted_one_is_refused() {
    let data = stream().concat();
    let (c, out) = cut(&data, 11 * S, 11 * S).unwrap();
    assert_eq!(
        (c, out.len()),
        (
            WindowCounts {
                read: 4,
                kept: 0,
                bytes: 0
            },
            0
        )
    );
    let (c, _) = cut(&[], 0, S).unwrap();
    assert_eq!(c, WindowCounts::default());
    let mut out = Vec::new();
    let err = frames_in_window(&mut Cursor::new(&data), &mut out, 12 * S, 11 * S).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(out.is_empty());
}

// REQ: OA-FEED-194
#[test]
fn a_damaged_or_cut_short_input_is_refused() {
    let f = stream();
    // A flipped payload byte fails the frame's CRC.
    let mut bad = f.concat();
    let at = f[0].len() + HEADER_LEN + 1;
    bad[at] ^= 0xff;
    let err = cut(&bad, 0, 100 * S).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    // A frame cut short at the end of the stream.
    let mut short = f.concat();
    short.truncate(short.len() - 3);
    let err = cut(&short, 0, 100 * S).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    // A failing output is an error, not a short count.
    struct Full;
    impl std::io::Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let data = f.concat();
    assert!(frames_in_window(&mut Cursor::new(&data), &mut Full, 0, 100 * S).is_err());
}

// REQ: OA-FEED-194
#[test]
fn windows_overlap_is_half_open() {
    assert!(windows_overlap(0, 10, 5, 15));
    assert!(windows_overlap(5, 15, 0, 10));
    assert!(windows_overlap(0, 10, 3, 4));
    assert!(!windows_overlap(0, 10, 10, 20), "touching at the end");
    assert!(!windows_overlap(10, 20, 0, 10), "touching at the start");
    assert!(windows_overlap(0, 11, 10, 20));
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oa-feed-slice-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn slice_cmd(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_oa-feed"))
        .arg("slice")
        .args(args)
        .output()
        .unwrap()
}

// REQ: OA-FEED-194
#[test]
fn the_slice_command_writes_a_new_file_and_refuses_to_overwrite_or_to_cut_damage() {
    let d = temp("cmd");
    let f = stream();
    let input = d.join("in.oaf");
    std::fs::write(&input, f.concat()).unwrap();
    let out = d.join("out.oaf");
    let (i, o) = (input.to_str().unwrap(), out.to_str().unwrap());
    let r = slice_cmd(&["--from", "11", "--to", "13", "--out", o, i]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let kept = (f[1].len() + f[2].len()) as u64;
    assert_eq!(
        String::from_utf8_lossy(&r.stdout).trim(),
        format!("slice frames_read=4 frames_kept=2 bytes={kept}")
    );
    assert_eq!(
        std::fs::read(&out).unwrap(),
        [f[1].clone(), f[2].clone()].concat()
    );
    // An existing output is never replaced.
    let again = slice_cmd(&["--from", "11", "--to", "13", "--out", o, i]);
    assert!(!again.status.success());
    assert_eq!(std::fs::read(&out).unwrap().len() as u64, kept);
    // A damaged input leaves no output behind.
    let mut bad = f.concat();
    bad[f[0].len() + HEADER_LEN + 1] ^= 0xff;
    let bad_in = d.join("bad.oaf");
    std::fs::write(&bad_in, bad).unwrap();
    let bad_out = d.join("bad-out.oaf");
    let r = slice_cmd(&[
        "--from",
        "0",
        "--to",
        "100",
        "--out",
        bad_out.to_str().unwrap(),
        bad_in.to_str().unwrap(),
    ]);
    assert!(!r.status.success());
    assert!(!bad_out.exists());
    // A range that is empty or inverted is a usage error.
    let r = slice_cmd(&["--from", "13", "--to", "13", "--out", o, i]);
    assert_eq!(r.status.code(), Some(2));
    // A range inside the sealed hold-out window (2026-11-20 from 00:00Z) is refused.
    let r = slice_cmd(&[
        "--from",
        "1795132800",
        "--to",
        "1795136400",
        "--out",
        d.join("s.oaf").to_str().unwrap(),
        i,
    ]);
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("sealed window"));
    assert!(!d.join("s.oaf").exists());
}

// REQ: OA-FEED-194
#[test]
fn the_slice_command_line_is_checked() {
    use oa_feed::cli::{parse, Command as C};
    let a = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    let ok = parse(&a(&[
        "slice", "--from", "1", "--to", "2", "--out", "o", "i",
    ]))
    .unwrap();
    assert_eq!(
        ok,
        C::Slice {
            input: "i".into(),
            out: "o".into(),
            from_unix_secs: 1,
            to_unix_secs: 2
        }
    );
    // Order does not matter.
    assert_eq!(
        ok,
        parse(&a(&[
            "slice", "i", "--to", "2", "--out", "o", "--from", "1"
        ]))
        .unwrap()
    );
    for bad in [
        &["slice", "--from", "1", "--to", "2", "--out", "o"][..],
        &["slice", "--to", "2", "--out", "o", "i"],
        &["slice", "--from", "1", "--out", "o", "i"],
        &["slice", "--from", "1", "--to", "2", "i"],
        &["slice", "--from", "2", "--to", "2", "--out", "o", "i"],
        &["slice", "--from", "3", "--to", "2", "--out", "o", "i"],
        &["slice", "--from", "x", "--to", "2", "--out", "o", "i"],
        &["slice", "--from", "1", "--to", "2", "--out", "o", "i", "j"],
        &[
            "slice", "--from", "1", "--from", "1", "--to", "2", "--out", "o", "i",
        ],
        &[
            "slice",
            "--from",
            "1",
            "--to",
            "9999999999999999999",
            "--out",
            "o",
            "i",
        ],
        &[
            "slice",
            "--from",
            "1",
            "--to",
            "99999999999",
            "--out",
            "o",
            "i",
        ],
        &[
            "slice", "--from", "1", "--to", "2", "--to", "3", "--out", "o", "i",
        ],
        &[
            "slice", "--from", "1", "--to", "2", "--out", "o", "--out", "p", "i",
        ],
        &["slice", "--from"],
    ] {
        assert!(parse(&a(bad)).is_err(), "{bad:?}");
    }
}
