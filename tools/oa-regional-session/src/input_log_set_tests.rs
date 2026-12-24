//! One log in several files is read as one (OA-REG-076, OA-REG-077).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{numbered, FILES_REFUSED, NEXT_NOT_THERE};
use crate::input_log::{
    framed_record, record_kind_and_body, InputSide, LogInput, StreamReader, HEADER_BYTES,
};
use crate::input_log_file::{evidence_path, open_evidence, open_log};
use crate::input_log_file::{replay_check, replay_lines_from};
use crate::input_log_recover::recover_prefix;
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::path::{Path, PathBuf};

const ADAPTATION: [u8; 32] = [7; 32];

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-log-set-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The files of a log of `inputs`: a new one begins behind each record that the log goes on when
/// `several`, and the log stays in one when not, as where no next file could be made.
fn files_of(inputs: &[LogInput], adaptation: &[u8; 32], several: bool) -> Vec<Vec<u8>> {
    let mut first = b"OAINLOG2".to_vec();
    first.extend_from_slice(adaptation);
    let mut tail = oa_sha256::sha256(&first);
    let mut files = vec![first];
    for (at, input) in inputs.iter().enumerate() {
        let (kind, body) = record_kind_and_body(input).unwrap();
        let (record, digest) = framed_record(at as u64, kind, &body, &tail);
        files.last_mut().unwrap().extend_from_slice(&record);
        tail = digest;
        if let (LogInput::GoesOn, true) = (input, several) {
            let number = files.len() as u32;
            files.push(next_header(adaptation, number, at as u64 + 1, &tail));
        }
    }
    files
}

/// The header of a file after the first, spelled out.
fn next_header(adaptation: &[u8; 32], file: u32, sequence: u64, previous: &[u8; 32]) -> Vec<u8> {
    let mut head = b"OAINLOG3".to_vec();
    head.extend_from_slice(adaptation);
    head.extend_from_slice(&file.to_le_bytes());
    head.push(0);
    head.extend_from_slice(&sequence.to_le_bytes());
    head.extend_from_slice(previous);
    head
}

fn write(log: &Path, files: &[Vec<u8>]) {
    for (number, bytes) in (0..).zip(files) {
        std::fs::write(numbered(log, number), bytes).unwrap();
    }
}

fn text(n: usize) -> LogInput {
    LogInput::Console(format!("entry {n}"))
}

/// Three files of 3, 3 and 2 records.
fn three_files() -> Vec<Vec<u8>> {
    let inputs = [
        text(0),
        text(1),
        LogInput::GoesOn,
        text(3),
        text(4),
        LogInput::GoesOn,
        text(6),
        text(7),
    ];
    files_of(&inputs, &ADAPTATION, true)
}

/// The records the log at `path` gives, and the fault that ends it.
fn read(path: &Path) -> (u64, String) {
    let mut reader = match StreamReader::new(open_log(path).unwrap(), &ADAPTATION) {
        Ok(reader) => reader,
        Err(fault) => return (0, fault.reason),
    };
    let mut records = 0;
    loop {
        match reader.next_record() {
            Ok(Some((at, _))) => {
                assert_eq!(at, records);
                records += 1;
            }
            Ok(None) => return (records, String::new()),
            Err(fault) => return (records, fault.reason),
        }
    }
}

// Derivation: the same eight records, six of them cutoffs, are written to three files, and to one as
// where no next file could be made. A replay, a replay checked against the evidence and the rebuild of
// a spare give for the three files the evidence lines of the one, frame, pixel and state digests
// included, and take all eight records.
// REQ: OA-REG-076, OA-REG-077, OA-REG-104
#[test]
fn a_log_in_three_files_replays_as_the_same_log_in_one() {
    let dir = scratch("three");
    let runtime = || -> RegionalRuntime {
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
    };
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 50,
        variant: LoadVariant::Conus,
    });
    let mut inputs: Vec<LogInput> = (1..=6)
        .map(|second| LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::commands::read_stamp(),
        })
        .collect();
    inputs.insert(2, LogInput::GoesOn);
    inputs.insert(5, LogInput::GoesOn);
    let adaptation = regional_adaptation_sha256(&runtime());
    let (one, set) = (dir.join("one.oalog"), dir.join("set.oalog"));
    write(&one, &files_of(&inputs, &adaptation, false));
    write(&set, &files_of(&inputs, &adaptation, true));
    let lines = |log: &Path| {
        let source = open_log(log).unwrap();
        let (lines, fault) = replay_lines_from(&mut runtime(), &mut InputSide::none(), source);
        assert_eq!(fault, None);
        lines
    };
    let whole = lines(&one);
    assert_eq!(whole.len(), inputs.len());
    assert_eq!(whole.iter().filter(|l| l.contains("\tframe\t")).count(), 6);
    assert_eq!(lines(&set), whole);
    for (number, records) in (0..).zip([0..3, 3..6, 6..8]) {
        let beside = evidence_path(&numbered(&set, number));
        std::fs::write(beside, whole[records].join("\n") + "\n").unwrap();
    }
    let evidence = open_evidence(&evidence_path(&set)).unwrap();
    let source = open_log(&set).unwrap();
    let checked = replay_check(&mut runtime(), &mut InputSide::none(), source, evidence);
    assert_eq!(checked, Ok(inputs.len()));
    let mode = crate::spare_rebuild::Mode::Finished;
    let rebuilt =
        crate::spare_rebuild::rebuild(runtime(), &set, &evidence_path(&set), mode, None).unwrap();
    assert_eq!((rebuilt.records, rebuilt.verified), (8, 8));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a set that lacks a file, or has one whose header does not go on from where the file
// before it ends, is refused by name after the records that are in order, and is no torn end. A set
// that lacks its last file is refused as well, as a log cut short is: that much a crash can leave, so
// a recovery keeps all it holds. A later file alone is refused.
// REQ: OA-REG-076
#[test]
fn files_that_do_not_go_together_are_refused_by_name() {
    let dir = scratch("refused");
    let set = dir.join("set.oalog");
    assert_eq!(three_files().len(), 3);
    write(&set, &three_files());
    assert_eq!(read(&set), (8, String::new()));

    std::fs::remove_file(numbered(&set, 1)).unwrap();
    let (records, why) = read(&set);
    assert_eq!(records, 3);
    assert_eq!(
        why,
        format!("{FILES_REFUSED}file 1 is not there and a later one is")
    );
    let refused = recover_prefix(open_log(&set).unwrap(), 0).expect_err("not a torn end");
    assert_eq!(refused.reason, why);

    // A byte of the adaptation, the number, the mode, the sequence and the digest of the header.
    for at in [8, 40, 44, 45, 53] {
        let mut files = three_files();
        files[1][at] ^= 1;
        write(&set, &files);
        let (records, why) = read(&set);
        assert_eq!(records, 3, "byte {at}");
        assert!(why.starts_with(FILES_REFUSED), "byte {at}: {why}");
    }

    write(&set, &three_files());
    let last = numbered(&set, 2);
    let (_, why) = read(&last);
    assert!(why.contains("give the first file"), "{why}");
    std::fs::remove_file(&last).unwrap();
    let (records, why) = read(&set);
    assert_eq!(records, 6);
    assert!(why.starts_with(NEXT_NOT_THERE), "{why}");
    let files = open_log(&set).unwrap();
    let total = files.total_bytes().unwrap();
    let kept = recover_prefix(files, total).unwrap();
    assert_eq!((kept.records, kept.cut_bytes), (6, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: two things a crash can leave between two files. The next file was made and the record
// that names it did not reach the disk: the log is read as if it had. And a session was taken up in a
// new file from the last whole record of a torn one: it is read on, and the torn bytes are the ones cut.
// REQ: OA-REG-076, OA-REG-078
#[test]
fn what_a_crash_leaves_between_two_files_is_read_on() {
    let dir = scratch("crash");
    let set = dir.join("set.oalog");
    let whole = three_files();
    let goes_on = record_kind_and_body(&LogInput::GoesOn).unwrap();
    let (record, _) = framed_record(2, goes_on.0, &goes_on.1, &[0; 32]);
    let mut files = whole.clone();
    let kept = files[0].len() - record.len();
    files[0].truncate(kept);
    write(&set, &files);
    assert_eq!(read(&set), (8, String::new()));

    let (kind, body) = record_kind_and_body(&text(0)).unwrap();
    let first = oa_sha256::sha256(&whole[0][..HEADER_BYTES]);
    let (record, tail) = framed_record(0, kind, &body, &first);
    let mut taken_up = next_header(&ADAPTATION, 1, 1, &tail);
    let (kind, body) = record_kind_and_body(&text(1)).unwrap();
    taken_up.extend_from_slice(&framed_record(1, kind, &body, &tail).0);
    let torn = 17;
    let old = whole[0][..HEADER_BYTES + record.len() + torn].to_vec();
    let log = dir.join("taken_up.oalog");
    write(&log, &[old, taken_up]);
    assert_eq!(read(&log), (2, String::new()));
    let files = open_log(&log).unwrap();
    let total = files.total_bytes().unwrap();
    let recovery = recover_prefix(files, total).unwrap();
    assert_eq!((recovery.records, recovery.cut_bytes), (2, torn as u64));
    let _ = std::fs::remove_dir_all(&dir);
}
