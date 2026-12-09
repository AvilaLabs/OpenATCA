//! The console's frames as a ring (row w2-66). The session has no frame limit; the console keeps
//! the files and the manifest rows of the newest `MAX_FRAMES` frames, and when a newer frame
//! pushes one out, its manifest row goes to `frames.log` beside the output and its two files are
//! removed. The log is what says what the removed files held (their hashes), so the evidence of a
//! session of any length stays whole while the disk and memory the frames take stay fixed.

use crate::surveillance::MAX_FRAMES;
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The log of the frames the ring has let go.
pub const FRAMES_LOG_FILE: &str = "frames.log";

/// The file name of a frame's report and picture.
fn frame_files(sequence: u64) -> [String; 2] {
    [
        format!("frame-{sequence:04}.txt"),
        format!("frame-{sequence:04}.ppm"),
    ]
}

pub(crate) struct FrameRing {
    output: PathBuf,
    capacity: usize,
    /// Sequence and manifest row of each frame kept, oldest first.
    rows: VecDeque<(u64, String)>,
    /// Frames let go to the log.
    logged: u64,
    /// Files that could not be removed when their frame left the ring (they stay on disk and are
    /// counted, never a stop of the session).
    removal_failures: u64,
}

impl FrameRing {
    pub(crate) fn new(output: &Path) -> Self {
        Self::with_capacity(output, MAX_FRAMES)
    }

    pub(crate) fn with_capacity(output: &Path, capacity: usize) -> Self {
        Self {
            output: output.to_path_buf(),
            capacity,
            rows: VecDeque::with_capacity(capacity),
            logged: 0,
            removal_failures: 0,
        }
    }

    /// Keeps the frame; when the ring is full the oldest frame goes to the log first.
    pub(crate) fn push(&mut self, sequence: u64, row: String) -> Result<(), String> {
        if self.rows.len() >= self.capacity {
            if let Some((old, old_row)) = self.rows.pop_front() {
                self.log_row(&old_row)?;
                self.logged += 1;
                for name in frame_files(old) {
                    // seal-allow: removes a file this run wrote in its own output directory
                    if std::fs::remove_file(self.output.join(name)).is_err() {
                        self.removal_failures += 1;
                    }
                }
            }
        }
        self.rows.push_back((sequence, row));
        Ok(())
    }

    fn log_row(&self, row: &str) -> Result<(), String> {
        let path = self.output.join(FRAMES_LOG_FILE);
        oa_sealed::refuse(&path)?;
        // seal-allow: append to the log this run creates in its own output directory, after path
        // refusal; the opened file is verified before writing.
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        oa_sealed::Sealed::production()
            .verify_open(&path, &file)
            .map_err(|e| e.to_string())?;
        file.write_all(row.as_bytes())
            .and_then(|_| file.sync_data())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The manifest text: a line naming the log (its hash and row count) when any frame has gone to
    /// it, then the rows of the frames kept.
    pub(crate) fn manifest(&self) -> Result<String, String> {
        let mut text = String::new();
        if self.logged > 0 {
            let path = self.output.join(FRAMES_LOG_FILE);
            let file = oa_sealed::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let hash = oa_sha256::sha256_reader(file).map_err(|e| e.to_string())?;
            text.push_str(&format!(
                "frames_log\t{FRAMES_LOG_FILE}\t{}\t{}\n",
                oa_sha256::to_hex(&hash),
                self.logged
            ));
        }
        if self.removal_failures > 0 {
            text.push_str(&format!(
                "frame_files_not_removed\t{}\n",
                self.removal_failures
            ));
        }
        for (_, row) in &self.rows {
            text.push_str(row);
        }
        Ok(text)
    }

    #[cfg(test)]
    pub(crate) fn kept(&self) -> usize {
        self.rows.len()
    }

    #[cfg(test)]
    pub(crate) fn logged(&self) -> u64 {
        self.logged
    }

    #[cfg(test)]
    pub(crate) fn removal_failures(&self) -> u64 {
        self.removal_failures
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-frame-ring-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_frame(dir: &Path, sequence: u64) -> String {
        for name in frame_files(sequence) {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        format!("frame\t{sequence}\n")
    }

    // REQ: OA-REG-097
    #[test]
    fn a_ring_that_is_not_full_logs_nothing_and_its_manifest_is_the_plain_rows() {
        let dir = scratch("edge");
        let mut ring = FrameRing::with_capacity(&dir, 4);
        for sequence in 1..=4 {
            let row = write_frame(&dir, sequence);
            ring.push(sequence, row).unwrap();
        }
        assert_eq!(ring.logged(), 0);
        assert_eq!(
            ring.manifest().unwrap(),
            "frame\t1\nframe\t2\nframe\t3\nframe\t4\n"
        );
        assert!(!dir.join(FRAMES_LOG_FILE).exists());
        // The next frame pushes the first out: its row is in the log, its files are gone.
        let row = write_frame(&dir, 5);
        ring.push(5, row).unwrap();
        assert_eq!(ring.logged(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.join(FRAMES_LOG_FILE)).unwrap(),
            "frame\t1\n"
        );
        assert!(!dir.join("frame-0001.txt").exists());
        assert!(!dir.join("frame-0001.ppm").exists());
        assert!(dir.join("frame-0002.ppm").exists());
        let manifest = ring.manifest().unwrap();
        assert!(
            manifest.starts_with("frames_log\tframes.log\t"),
            "{manifest}"
        );
        assert!(manifest.ends_with("\t1\nframe\t2\nframe\t3\nframe\t4\nframe\t5\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // REQ: OA-REG-097
    #[test]
    fn three_hours_of_frames_keep_the_newest_512_on_disk_and_every_older_row_in_the_log() {
        let dir = scratch("hours");
        let mut ring = FrameRing::new(&dir);
        let frames = 3 * 3_600 + 1;
        for sequence in 1..=frames {
            let row = write_frame(&dir, sequence);
            ring.push(sequence, row).unwrap();
            assert!(ring.kept() <= MAX_FRAMES);
        }
        assert_eq!(ring.kept(), MAX_FRAMES);
        assert_eq!(ring.logged(), frames - MAX_FRAMES as u64);
        assert_eq!(ring.removal_failures(), 0);
        let on_disk = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("frame-"))
            .count();
        assert_eq!(on_disk, 2 * MAX_FRAMES);
        let log = std::fs::read_to_string(dir.join(FRAMES_LOG_FILE)).unwrap();
        let expected: String = (1..=frames - MAX_FRAMES as u64)
            .map(|s| format!("frame\t{s}\n"))
            .collect();
        assert_eq!(
            log, expected,
            "the log holds every frame that left, in order"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
