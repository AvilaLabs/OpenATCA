//! The rolling compressed log (row w2-66).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{Rolling, RollingConfig};
use crate::input_log::Durable;
use oa_zip::{GzipReader, InflateLimits};
use std::io::Write;
use std::sync::atomic::Ordering;

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-rolling-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn inflate(path: &std::path::Path) -> Vec<u8> {
    // seal-allow: test reads back a chunk it wrote in its temp dir
    let bytes = std::fs::read(path).unwrap();
    let mut reader = GzipReader::new(InflateLimits {
        max_output: 1 << 30,
        max_ratio: u64::MAX,
        ratio_exempt_bytes: u64::MAX,
    });
    let mut out = Vec::new();
    reader
        .push::<()>(&bytes, &mut |b| {
            out.extend_from_slice(b);
            Ok(())
        })
        .unwrap();
    out
}

// REQ: OA-REG-097
#[test]
fn the_rolling_log_keeps_only_the_newest_chunks_and_each_inflates_to_what_was_written() {
    let dir = scratch("window");
    let mut sink = Rolling::create(RollingConfig {
        dir: dir.clone(),
        chunk_syncs: 2,
        keep: 3,
        cap_bytes: u64::MAX,
    })
    .unwrap();
    let mut written = Vec::new();
    for cutoff in 0u8..9 {
        let record = vec![cutoff; 4000];
        sink.write_all(&record).unwrap();
        sink.flush().unwrap();
        sink.make_durable().unwrap();
        written.push(record);
    }
    // Nine cutoffs in chunks of two: chunks 0..=3 are closed, the fifth is open with one cutoff;
    // three stay, the one being written included.
    let names = names(&dir);
    assert_eq!(names, ["log-000002.gz", "log-000003.gz", "log-000004.gz"]);
    assert_eq!(
        inflate(&dir.join("log-000002.gz")),
        [written[4].clone(), written[5].clone()].concat()
    );
    assert_eq!(
        inflate(&dir.join("log-000003.gz")),
        [written[6].clone(), written[7].clone()].concat()
    );
    // The open chunk is sync-flushed at every cutoff, so what was written is readable now.
    assert_eq!(inflate(&dir.join("log-000004.gz")), written[8]);
    // Deleted chunks still count in the bytes written; the window is smaller.
    let on_disk: u64 = names
        .iter()
        // seal-allow: test reads the chunk sizes it wrote in its temp dir
        .map(|n| std::fs::metadata(dir.join(n)).unwrap().len())
        .sum();
    assert!(sink.written.load(Ordering::Relaxed) > on_disk);
    let _ = std::fs::remove_dir_all(&dir);
}

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 56) as u8
        })
        .collect()
}

fn names(dir: &std::path::Path) -> Vec<String> {
    // seal-allow: test lists the chunks it wrote in its temp dir
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// The closed chunks are held to the byte cap, oldest first, the chunk being written is never
// deleted, and the evidence of a pruned chunk goes with it.
// REQ: OA-REG-097
#[test]
fn the_byte_cap_prunes_the_oldest_chunks_first_and_the_evidence_follows() {
    let dir = scratch("cap");
    let mut sink = Rolling::create(RollingConfig {
        dir: dir.clone(),
        chunk_syncs: 1,
        keep: 1_000,
        cap_bytes: 10_000,
    })
    .unwrap();
    let mut evidence = super::RollingEvidence::create(
        &RollingConfig {
            dir: dir.clone(),
            chunk_syncs: 1,
            keep: 1_000,
            cap_bytes: 10_000,
        },
        sink.chunk.clone(),
        sink.oldest.clone(),
    )
    .unwrap();
    for cutoff in 0u64..12 {
        sink.write_all(&noise(cutoff, 4_000)).unwrap();
        sink.flush().unwrap();
        sink.make_durable().unwrap();
        evidence.write_all(b"line\n").unwrap();
        let held: u64 = sink.closed.iter().map(|(_, size)| size).sum();
        assert!(held <= 10_000, "cutoff {cutoff}: {held} bytes held");
        // Every chunk from the oldest kept to the open one is there: none in the middle went.
        let oldest = sink.oldest.load(Ordering::Relaxed);
        let want: Vec<String> = (oldest..=sink.index)
            .flat_map(|i| [format!("evidence-{i:06}.gz"), format!("log-{i:06}.gz")])
            .collect();
        let mut have = names(&dir);
        have.sort();
        let mut want = want;
        want.sort();
        assert_eq!(have, want, "cutoff {cutoff}");
    }
    // 4,000 bytes of noise a chunk, 10,000 allowed: two closed chunks and the open one.
    assert_eq!(sink.closed.len(), 2);
    assert_eq!(sink.oldest.load(Ordering::Relaxed), sink.index - 2);
    let _ = std::fs::remove_dir_all(&dir);
}

// No count of a rolling log is of the whole log: the fill samples show no limit.
// REQ: OA-REG-097
#[test]
fn a_rolling_log_has_no_lifetime_record_or_byte_limit() {
    let dir = scratch("nolimit");
    let (log, _) = super::FileLog::create_rolling(
        [0; 32],
        RollingConfig {
            dir: dir.clone(),
            chunk_syncs: 10,
            keep: 3,
            cap_bytes: u64::MAX,
        },
    )
    .unwrap();
    for sample in log.fill() {
        assert_eq!(sample.capacity, crate::fill_monitor::NO_LIMIT);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// A chunk that has taken its record bound ends at the next cutoff, long before its cutoffs
// would: the count is of the chunk, and the log goes on in the next one.
// REQ: OA-REG-097
#[test]
fn a_chunk_that_reaches_its_record_bound_ends_at_the_cutoff() {
    let dir = scratch("records");
    let mut sink = Rolling::create(RollingConfig {
        dir: dir.clone(),
        chunk_syncs: 1_000,
        keep: 10,
        cap_bytes: u64::MAX,
    })
    .unwrap();
    for record in 0u8..25 {
        sink.write_all(&[record; 8]).unwrap();
    }
    assert_eq!(sink.index, 0);
    sink.make_durable().unwrap();
    assert_eq!(sink.index, 1, "25 records is past the bound of the chunk");
    sink.write_all(&[1; 8]).unwrap();
    sink.make_durable().unwrap();
    assert_eq!(sink.index, 1, "one record does not end the next");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: splitting the sync into the flush now and the wait for the disk later changes when
// the disk is told, not what a chunk holds. Nine cutoffs of 4,000 bytes in chunks of two leave the
// same chunk names and, inflated, the same bytes whether each sync is made at once or prepared and
// its job run after the next cutoff has been written, and every chunk that was closed is
// complete (it inflates).
// REQ: OA-REG-078
#[test]
fn a_prepared_sync_leaves_the_chunks_a_sync_at_once_leaves() {
    let mut seen = Vec::new();
    for prepared in [false, true] {
        let dir = scratch(if prepared { "prepared" } else { "at-once" });
        let mut sink = Rolling::create(RollingConfig {
            dir: dir.clone(),
            chunk_syncs: 2,
            keep: 3,
            cap_bytes: u64::MAX,
        })
        .unwrap();
        let mut late = Vec::new();
        for cutoff in 0u8..9 {
            sink.write_all(&vec![cutoff; 4000]).unwrap();
            sink.flush().unwrap();
            if prepared {
                // The job of the cutoff before runs after this cutoff's record is written.
                late.push(sink.prepare_sync().unwrap());
                if late.len() > 1 {
                    late.remove(0)().unwrap();
                }
            } else {
                sink.make_durable().unwrap();
            }
        }
        for job in late {
            job().unwrap();
        }
        let names = names(&dir);
        let inflated: Vec<Vec<u8>> = names.iter().map(|n| inflate(&dir.join(n))).collect();
        seen.push((names, inflated));
    }
    assert_eq!(seen[0], seen[1]);
}
