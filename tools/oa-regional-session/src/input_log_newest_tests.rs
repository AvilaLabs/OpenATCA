#![allow(clippy::unwrap_used)]

use super::{last_cutoff, Newest};
use crate::entry_audit::Stamp;
use crate::input_log::{framed_record, record_kind_and_body, LogInput};
use crate::input_log_set::{numbered, NextHeader};
use crate::ReceiptBatch;

const ADAPTATION: [u8; 32] = [7; 32];

fn cutoff(second: i64) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            receipt_ns: second * 1_000_000_000,
            source_clock_regressions: 0,
            events: Vec::new(),
            route_text: Default::default(),
        },
        stamp: Stamp {
            wall_ms: second * 1_000 + 1,
            monotonic_ns: 0,
        },
    }
}

/// `head` and behind it the records of `inputs`, numbered from `at`, the first behind the digest `tail`.
fn file(mut head: Vec<u8>, at: u64, mut tail: [u8; 32], inputs: &[LogInput]) -> Vec<u8> {
    for (number, input) in (at..).zip(inputs) {
        let (kind, body) = record_kind_and_body(input).unwrap();
        let (record, digest) = framed_record(number, kind, &body, &tail);
        head.extend_from_slice(&record);
        tail = digest;
    }
    head
}

// Derivation: a copy that begins at file 2, with no first file: its newest cutoff is that of the last file
// that has one, and a record cut short behind it takes nothing from it. A log of one file, and one with no
// cutoff.
// REQ: OA-REG-140
#[test]
fn the_newest_cutoff_is_read_from_the_last_file_that_has_one() {
    let dir = std::env::temp_dir().join(format!("oa-newest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("session.oalog");
    let head = |file| {
        NextHeader {
            file,
            training: false,
            sequence: 40,
            previous: [1; 32],
        }
        .bytes(&ADAPTATION)
    };
    let newest = |second: i64| {
        Some(Newest {
            receipt_ns: second * 1_000_000_000,
            wall_ms: second * 1_000 + 1,
        })
    };
    let mut torn = file(head(2), 40, [1; 32], &[cutoff(5), cutoff(6)]);
    torn.extend_from_slice(&[9; 7]);
    std::fs::write(numbered(&log, 2), torn).unwrap();
    assert_eq!(last_cutoff(&log), Ok(newest(6)));
    std::fs::write(numbered(&log, 3), file(head(3), 40, [1; 32], &[])).unwrap();
    assert_eq!(last_cutoff(&log), Ok(newest(6)));

    let one = dir.join("one.oalog");
    let first = [b"OAINLOG2".as_slice(), &ADAPTATION].concat();
    let tail = oa_sha256::sha256(&first);
    std::fs::write(&one, file(first.clone(), 0, tail, &[cutoff(2), cutoff(3)])).unwrap();
    assert_eq!(last_cutoff(&one), Ok(newest(3)));
    std::fs::write(&one, first).unwrap();
    assert_eq!(last_cutoff(&one), Ok(None));
    let _ = std::fs::remove_dir_all(&dir);
}
