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
    // seal-allow: test lists the chunks it wrote in its temp dir
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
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
