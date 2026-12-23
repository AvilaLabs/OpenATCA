//! The checkpoint file of the committed excerpt (docs/NODE_NETWORK.md section 6b): the run's
//! checkpoints as canonical text are the committed file, whichever SHA-256 rounds hash, and a
//! changed value is named by lane, window and field. CI runs the same program on x86-64 and
//! arm64 and requires the two files to be the same bytes (`check_node_checkpoints.py`); this
//! is the same file on the machine the tests run on, pinned in the repository.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use oa_node_check::checkpoint_file::{differences, render, Difference, Field, LANE, LIVE, MAGIC};
use oa_node_check::{excerpt, read_inputs};
use oa_record::{base64_decode, base64_encode};
use oa_regional_session::input_log::LogInput;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn recording() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(excerpt::RECORDING_DIR)
        .join(excerpt::RECORDING)
}

fn golden() -> String {
    std::fs::read_to_string(golden_path("excerpt.checkpoints")).unwrap()
}

/// A directory the run is to make, removed when this is dropped, a test that fails included (a
/// run leaves 600 MB in it).
struct Fresh(PathBuf);

impl std::ops::Deref for Fresh {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_dir(name: &str) -> Fresh {
    common::remove_dead_scratch("oa-node-checkpoints-");
    let dir =
        std::env::temp_dir().join(format!("oa-node-checkpoints-{}-{name}", std::process::id()));
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    Fresh(dir)
}

const HOW_TO_UPDATE: &str = "if the change was meant (the engine's state or the excerpt's inputs \
    moved), list this pin among the landing's moved pins and regenerate it: build `oa-node-checkpoints`, copy the binary (the \
    session refuses to hash an executable with two names) and run it with the recording, a new scratch \
    directory and `tools/oa-node-check/tests/golden/excerpt.checkpoints` as the output, then \
    `sha256sum excerpt.checkpoints > excerpt.checkpoints.sha256` beside it";

// REQ: OA-NOD-015
#[test]
fn the_excerpt_run_writes_the_committed_checkpoint_file_with_either_sha256_path() {
    // Derivation: the file is a function of the recording and the engine alone. A run reads
    // no clock and no state of the disk into it (`without_the_machine`), so the whole pipeline
    // writes the one committed text, and a second pass of the node over the same log on the
    // portable SHA-256 rounds, the first having used whatever the CPU has, writes it again. A
    // reading of the clock, a host or a path in the file, or a SHA-256 path that hashed
    // differently, would make a run differ from the committed file, and the difference is named.
    let want = golden();
    let dir = fresh_dir("default");
    let log = excerpt::write_log(&recording(), &dir).unwrap();
    let first = render(&excerpt::run_log(&log, &dir).unwrap());
    let found = differences(&want, &first);
    assert!(
        found.is_empty(),
        "the checkpoints differ from the committed file: {}; {HOW_TO_UPDATE}",
        found
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
    assert_eq!(first, want);
    oa_sha256_ni::force_scalar();
    assert_eq!(oa_sha256_ni::path(), oa_sha256_ni::Path::Scalar);
    let second = render(&excerpt::run_log(&log, &fresh_dir("scalar")).unwrap());
    assert_eq!(
        differences(&first, &second),
        Vec::new(),
        "the portable SHA-256 rounds gave other checkpoints than the first pass"
    );
    assert_eq!(first, second);
}

/// The frames the session has written under `out`.
fn frames(out: &Path) -> usize {
    std::fs::read_dir(out).map_or(0, |entries| {
        let names = entries.filter_map(|e| e.ok()?.file_name().into_string().ok());
        names
            .filter(|n| n.starts_with("frame-") && n.ends_with(".ppm"))
            .count()
    })
}

// REQ: OA-NOD-015, OA-REG-078
#[test]
fn a_disk_that_fell_behind_while_the_log_was_written_changes_no_checkpoint() {
    // Derivation: the session hands the sync of each second to a writer thread and goes on. The
    // sync of the 169th second does not return until the session has written four frames more, so
    // three seconds are not on disk when the 172nd is written, and the session records before it
    // that its log is behind, and later that it is not (OA-REG-078). The 172nd is in the 35th window
    // (358938034). Those records are of the disk and not of the recording, so the checkpoints are the
    // committed ones.
    let dir = fresh_dir("behind");
    let out = dir.join("out");
    let syncs = AtomicUsize::new(0);
    oa_regional_session::step_io::set_call_hook(
        &dir,
        Arc::new(move |label| {
            if label == "input-log-sync" && syncs.fetch_add(1, Ordering::Relaxed) == 168 {
                let (until, by) = (frames(&out) + 4, Instant::now() + Duration::from_secs(9));
                while frames(&out) < until && Instant::now() < by {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }),
    );
    let log = excerpt::write_log(&recording(), &dir).unwrap();
    let inputs = read_inputs(&log, &excerpt::runtime().unwrap()).unwrap();
    let lags: Vec<u32> = inputs
        .iter()
        .filter_map(|input| match input {
            LogInput::LogBehind { lag } => Some(*lag),
            _ => None,
        })
        .collect();
    assert!(lags.contains(&3), "{lags:?}");
    let text = render(&excerpt::run_log(&log, &dir).unwrap());
    assert_eq!(differences(&golden(), &text), Vec::new());
    assert_eq!(text, golden());
}

// REQ: OA-NOD-015
#[test]
fn the_committed_file_has_the_shape_the_checker_reads_and_the_committed_digest() {
    // Derivation: `check_node_checkpoints.py` parses the same lines, so this shape is what it
    // reads: the header, 60 live lines and 59 comparison lines, each with a plain window number
    // and record size and three canonical base64 hashes of 32 bytes, windows in order and the
    // record growing, an end line that counts them, and nothing else (no tab, no carriage return,
    // no non-ASCII byte). The digest beside it is the SHA-256 of the file, which CI compares.
    let text = golden();
    assert!(text.is_ascii() && !text.contains(['\t', '\r']) && text.ends_with('\n'));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], MAGIC);
    assert!(lines[1].starts_with("recording zau-2026.11.14-2100-2105Z.oaf from "));
    assert_eq!(lines[2], "columns lane window size root inputs state");
    assert_eq!(lines.last().copied(), Some("end live 60 comparison 59"));
    for (lane, count) in [(LIVE, 60usize), (LANE, 59)] {
        let rows: Vec<Vec<&str>> = lines
            .iter()
            .filter(|l| l.split(' ').next() == Some(lane))
            .map(|l| l.split(' ').collect())
            .collect();
        assert_eq!(rows.len(), count, "{lane}");
        for row in &rows {
            assert_eq!(row.len(), 6);
            let (window, size) = (
                row[1].parse::<u64>().unwrap(),
                row[2].parse::<u64>().unwrap(),
            );
            assert_eq!((row[1], row[2]), (&*window.to_string(), &*size.to_string()));
            for hash in &row[3..] {
                let raw = base64_decode(hash).unwrap();
                assert_eq!(raw.len(), 32);
                assert_eq!(base64_encode(&raw), *hash);
            }
        }
        for pair in rows.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            assert_eq!(
                b[1].parse::<u64>().unwrap(),
                a[1].parse::<u64>().unwrap() + 1
            );
            assert!(b[2].parse::<u64>().unwrap() > a[2].parse::<u64>().unwrap());
        }
        // The picture moves from window to window: the file does not compare a constant.
        let mut states: Vec<&str> = rows.iter().map(|r| r[5]).collect();
        states.sort_unstable();
        states.dedup();
        assert!(
            states.len() * 2 >= count,
            "{} states in {count} windows",
            states.len()
        );
    }
    let pin = std::fs::read_to_string(golden_path("excerpt.checkpoints.sha256")).unwrap();
    let want = oa_sha256::to_hex(&oa_sha256::sha256(text.as_bytes()));
    assert_eq!(
        pin.split_whitespace().collect::<Vec<_>>(),
        [want.as_str(), "excerpt.checkpoints"],
        "the committed digest is not the SHA-256 of the committed file"
    );
}

/// `text` with one bit of one value flipped: bit `bit` of the number or of the decoded hash in
/// column `column` (0 window number, 1 size, 2 root, 3 input hash, 4 state hash) of the first
/// `lane` line whose window is `window`.
fn flipped(text: &str, lane: &str, window: u64, column: usize, bit: u32) -> String {
    let mut done = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|l| {
            let mut cells: Vec<String> = l.split(' ').map(str::to_owned).collect();
            if done || cells.len() != 6 || cells[0] != lane || cells[1] != window.to_string() {
                return l.to_owned();
            }
            done = true;
            let cell = &mut cells[column + 1];
            *cell = if column < 2 {
                (cell.parse::<u64>().unwrap() ^ (1 << bit)).to_string()
            } else {
                let mut raw = base64_decode(cell).unwrap();
                raw[usize::try_from(bit / 8).unwrap()] ^= 1 << (bit % 8);
                base64_encode(&raw)
            };
            cells.join(" ")
        })
        .collect();
    assert!(done, "no {lane} line for window {window}");
    lines.join("\n")
}

// REQ: OA-NOD-015
#[test]
fn a_flipped_bit_in_one_value_is_named_by_lane_window_and_field() {
    // Derivation: the comparison must say which window and which value. For each of the five
    // values, in a live line and in a comparison line, one bit of the committed file's value is
    // flipped; the comparison must report that lane, that window and that one value, and no
    // other line. The size, the root and the input hash are computed from the inputs alone, so
    // a difference in one of them is a difference of inputs; a state hash alone is the engine.
    let text = golden();
    assert_eq!(differences(&text, &text), Vec::new());
    let first_window = 358_938_000u64;
    for (lane, window) in [(LIVE, first_window + 23), (LANE, first_window + 41)] {
        for (column, field, inputs) in [
            (0, Field::Window, true),
            (1, Field::Size, true),
            (2, Field::Root, true),
            (3, Field::InputHash, true),
            (4, Field::StateHash, false),
        ] {
            let bad = flipped(&text, lane, window, column, 5 + column as u32);
            assert_ne!(bad, text);
            let found = differences(&text, &bad);
            // A window number that was changed is reported at the window the first file has.
            assert_eq!(
                found,
                vec![Difference {
                    lane: lane.to_owned(),
                    window: window.to_string(),
                    fields: vec![field],
                }],
                "{lane} {window} {field:?}"
            );
            assert_eq!(found[0].inputs_differ(), inputs);
            // The same value flipped in the other file is the same answer.
            assert_eq!(differences(&bad, &text).len(), 1);
        }
    }
    // The earliest window of a lane is the one named, whatever comes after it.
    let two = flipped(
        &flipped(&text, LIVE, first_window + 50, 4, 1),
        LIVE,
        first_window + 9,
        3,
        1,
    );
    let found = differences(&text, &two);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].window, (first_window + 9).to_string());
    let shown = found[0].to_string();
    assert!(
        shown.contains("input hash") && shown.contains("the inputs differ"),
        "{shown}"
    );
    let engine = differences(&text, &flipped(&text, LANE, first_window + 7, 4, 1))[0].to_string();
    assert!(
        engine.contains("comparison lane, window 358938007: state hash differs")
            && engine.contains("the engine's state differs"),
        "{engine}"
    );
    // A missing line is named too.
    let short: String = text
        .lines()
        .filter(|l| !l.starts_with("comparison 358938058 "))
        .map(|l| format!("{l}\n"))
        .collect();
    let found = differences(&text, &short);
    assert_eq!(found[0].lane, LANE);
    assert_eq!(found[0].fields, vec![Field::Shape]);
}
