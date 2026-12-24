//! The manifest names the input log by its length and the hash of its two ends, and a log is read
//! at most 128 KiB for it (OA-REG-116).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use std::io::Cursor;
use std::path::PathBuf;

/// A file of `length` bytes that has none: every byte is zero, and what is read from it is counted.
/// Four gibibytes of it cost nothing, as a sparse file does.
struct Counted {
    length: u64,
    at: u64,
    read: u64,
    calls: u64,
}

impl Counted {
    fn of(length: u64) -> Self {
        Self {
            length,
            at: 0,
            read: 0,
            calls: 0,
        }
    }
}

impl Read for Counted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.length.saturating_sub(self.at);
        let count = usize::try_from(left)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        buffer[..count].fill(0);
        self.at += count as u64;
        self.read += count as u64;
        self.calls += 1;
        Ok(count)
    }
}

impl Seek for Counted {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.at = match to {
            SeekFrom::Start(at) => at,
            SeekFrom::End(back) => self.length.saturating_add_signed(back),
            SeekFrom::Current(by) => self.at.saturating_add_signed(by),
        };
        Ok(self.at)
    }
}

fn scratch(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("oa-log-identity-{name}-{}", std::process::id()))
}

// Derivation: the bytes read are counted, not the time. A log of 4 GiB (the plain log's cap) is
// read for its two ends, 128 KiB, and no more; one of 100 KiB is read whole; one of 128 KiB is the
// most that is read whole, and one byte more is read at its ends.
// REQ: OA-REG-116
#[test]
fn a_log_is_read_at_most_its_two_ends_whatever_its_size() {
    for (length, most) in [
        (4u64 << 30, MOST_READ),
        (1 << 20, MOST_READ),
        (MOST_READ + 1, MOST_READ),
        (MOST_READ, MOST_READ),
        (100 * 1024, 100 * 1024),
        (0, 0),
    ] {
        let mut file = Counted::of(length);
        let line = identity_of(&mut file).unwrap();
        assert!(line.starts_with(&format!("{length}\t")), "{line}");
        assert_eq!(file.read, most, "length {length}");
        assert!(file.read <= MOST_READ);
    }
}

// Derivation: a log of another length, of another start and of another end are each another's:
// the manifest of one is not read for the others. The bytes between the ends are not named; that is
// what the replay and the chain are for.
// REQ: OA-REG-116
#[test]
fn a_log_of_other_length_start_or_end_is_another_s_and_the_middle_is_not_checked() {
    let path = scratch("other");
    let log: Vec<u8> = (0..300 * 1024u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &log).unwrap();
    let identity = log_identity(&path).unwrap();
    assert_eq!(identity_of(&mut Cursor::new(&log)).unwrap(), identity);
    let name = crate::operator::log_file_name(&path);
    let manifest = format!(
        "OA\n{}{name}\t{identity}\n",
        crate::input_log_file::INPUT_LOG_MARK
    );
    assert!(manifest_is_of(&manifest, &path));
    // One byte more in the middle: both ends are the same, and only the length tells.
    let mut longer = log.clone();
    longer.insert(150 * 1024, 0);
    let mut start = log.clone();
    start[0] ^= 1;
    let mut end = log.clone();
    let last = end.len() - 1;
    end[last] ^= 1;
    let mut middle = log.clone();
    middle[150 * 1024] ^= 1;
    for (what, bytes, is_of) in [
        ("other length", longer, false),
        ("other start", start, false),
        ("other end", end, false),
        ("other middle", middle, true),
    ] {
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(manifest_is_of(&manifest, &path), is_of, "{what}");
    }
    let _ = std::fs::remove_file(&path);
}

// Derivation: a log in one file has no second line. One in three names two later files and the last
// of them by its length and ends, so a last file that is changed, or one more file, is not that log.
// REQ: OA-REG-076
#[test]
fn the_manifest_names_the_last_file_a_log_went_on_in() {
    let dir = std::env::temp_dir().join(format!("oa-log-identity-set-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("run.oalog");
    let file = |number| crate::input_log_set::numbered(&log, number);
    std::fs::write(&log, b"first").unwrap();
    assert_eq!(input_log_line(&log).lines().count(), 1);
    std::fs::write(file(1), b"second").unwrap();
    std::fs::write(file(2), b"third file").unwrap();
    let manifest = input_log_line(&log);
    let later = manifest.lines().nth(1).unwrap();
    assert!(
        later.starts_with("input_log_later_files\t2\t10\t"),
        "{later}"
    );
    assert!(manifest_is_of(&manifest, &log));
    std::fs::write(file(2), b"third filE").unwrap();
    assert!(!manifest_is_of(&manifest, &log));
    std::fs::write(file(2), b"third file").unwrap();
    std::fs::write(file(3), b"x").unwrap();
    assert!(!manifest_is_of(&manifest, &log));
    let _ = std::fs::remove_dir_all(&dir);
}
