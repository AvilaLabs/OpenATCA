//! The operator journal as a window (row w2-66). The newest `window` bytes stay in memory; when a
//! row would not fit, whole rows from the front are moved to a log file beside the output, so the
//! journal of a session of any length takes a fixed size. The log followed by the window is the
//! journal an unbounded one would hold, byte for byte.
//!
//! A deferred digest leaves a placeholder in a row that is written into later, so the window keeps
//! every row from the earliest placeholder not yet filled (the pin) to the end; with no room left
//! that way a push is refused, as a full journal is.
//!
//! With an archive writer (see [`crate::archive_writer`]) the move is a hand-over: the rows are
//! copied to the writer and stay in the window until the writer says they are on disk, so a row is
//! never only in memory and gone from it. Which rows move is decided as it always was, from the
//! rows pushed and not from when the disk answers, so a healthy disk gives the log and the window
//! it always gave. Room is kept for [`SPILL_ROOM_PARTS`] eighths of the window of rows handed over
//! and not yet on disk; when a hand-over would pass it, or the writer cannot take one or has had a
//! spill fail, nothing moves and the window fills, as it does with no log: the entries that no longer
//! fit are refused at the journal's limit and counted, and the rest of the session goes on.

use crate::archive_writer::Archive;
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The log older rows go to, beside the output.
pub const JOURNAL_LOG_FILE: &str = "operator-journal.log";

/// The window: 16 MiB.
pub const MAX_OPERATOR_JOURNAL_BYTES: usize = 16 * 1024 * 1024;

/// The window's memory beyond itself that rows handed over and not yet on disk may take, in eighths
/// of the window: five. A hand-over is a quarter of the window and a row, so this holds two.
pub const SPILL_ROOM_PARTS: usize = 5;

/// A7.2: cold operator evidence. The storage is one window of bytes; older rows are in the log.
#[derive(Debug)]
pub struct OperatorJournal {
    bytes: Vec<u8>,
    /// Rows turned away because the journal had no room.
    refused: u64,
    /// Bytes of the journal already moved to the log: the stream position of `bytes[0]`.
    base: usize,
    /// The earliest stream position that must stay in memory (a digest still to be filled in).
    pin: Option<usize>,
    /// The log older rows go to; none keeps the journal a plain bound of `window` bytes.
    log: Option<PathBuf>,
    /// Rows and bytes moved to the log.
    moved_rows: u64,
    window: usize,
    /// The writer the log is written through, when it is not written at once.
    archive: Option<Archive>,
    /// The stream position up to which rows are handed over: `base` plus the rows still in the
    /// window that are on the writer's queue or being written.
    committed: usize,
    /// The length and rows of each hand-over not yet on disk, oldest first.
    handed: VecDeque<(usize, u64)>,
}

pub fn operator_journal_new() -> OperatorJournal {
    OperatorJournal::with_window(MAX_OPERATOR_JOURNAL_BYTES)
}

impl OperatorJournal {
    pub(crate) fn with_window(window: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(4096),
            refused: 0,
            base: 0,
            pin: None,
            log: None,
            moved_rows: 0,
            window,
            archive: None,
            committed: 0,
            handed: VecDeque::new(),
        }
    }

    /// Older rows go to `path` through `archive`, which makes the calls on the disk.
    pub(crate) fn spill_through(&mut self, path: &Path, archive: Archive) {
        self.log = Some(path.to_path_buf());
        self.archive = Some(archive);
    }

    /// The bytes of the window that are handed over and not on disk.
    fn unacked(&self) -> usize {
        match self.archive.as_ref() {
            None => 0,
            Some(archive) => {
                let acked = usize::try_from(archive.spilled()).unwrap_or(usize::MAX);
                self.committed.saturating_sub(self.base.max(acked))
            }
        }
    }

    /// The bytes at the front of the window that are handed over: not for the window's own room.
    fn handed_len(&self) -> usize {
        self.committed.saturating_sub(self.base)
    }

    /// Takes off the window the rows the writer has put on disk.
    pub(crate) fn reap(&mut self) {
        let Some(archive) = self.archive.as_ref() else {
            return;
        };
        let acked = usize::try_from(archive.spilled()).unwrap_or(usize::MAX);
        while let Some(&(len, rows)) = self.handed.front() {
            if self.base.saturating_add(len) > acked {
                break;
            }
            self.handed.pop_front();
            self.bytes.drain(..len);
            self.base += len;
            self.moved_rows += rows;
        }
    }

    /// Older rows go to `path` (appended) instead of being refused at the window's size.
    #[cfg(test)]
    pub(crate) fn spill_to(&mut self, path: &Path) {
        self.log = Some(path.to_path_buf());
    }

    /// The stream position after the last byte: bytes moved plus bytes held.
    pub(crate) fn end(&self) -> usize {
        self.base.saturating_add(self.bytes.len())
    }

    /// Drops the log: the journal is the plain bound of its window, as a full-journal test needs.
    #[cfg(test)]
    pub(crate) fn without_log(&mut self) {
        self.log = None;
    }

    /// Sets the earliest position that must stay in memory.
    pub(crate) fn set_pin(&mut self, pin: Option<usize>) {
        self.pin = pin;
    }

    /// How many bytes could be moved to the log now: up to the last row boundary before the pin,
    /// or all held bytes when nothing is pinned. Zero without a log.
    fn movable(&self) -> usize {
        if self.log.is_none() {
            return 0;
        }
        let from = self.handed_len();
        let mut limit = match self.pin {
            Some(pin) => pin.saturating_sub(self.base).min(self.bytes.len()),
            None => self.bytes.len(),
        };
        let mut bounded = self.pin.is_some();
        if let Some(archive) = self.archive.as_ref() {
            let room = (self.window / 8 * SPILL_ROOM_PARTS).saturating_sub(self.unacked());
            if archive.spill_broken() || room == 0 {
                return 0;
            }
            if from.saturating_add(room) < limit {
                limit = from + room;
                bounded = true;
            }
        }
        match self.bytes.get(from..limit) {
            Some(held) if bounded => held
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |at| at + 1),
            Some(held) => held.len(),
            None => 0,
        }
    }

    /// Whether `extra` more bytes can be held, by moving rows to the log if need be.
    pub(crate) fn can_hold(&self, extra: usize) -> bool {
        let over = self
            .bytes
            .len()
            .saturating_sub(self.handed_len())
            .saturating_add(extra)
            .saturating_sub(self.window);
        over <= self.movable()
    }

    /// The patch of a deferred digest: `text` goes where the placeholder is.
    pub(crate) fn patch(&mut self, at: usize, text: &[u8]) -> Result<(), &'static str> {
        self.reap();
        let held = at
            .checked_sub(self.base)
            .and_then(|from| self.bytes.get_mut(from..from.checked_add(text.len())?))
            .ok_or("operator journal digest outside the window; REPORT TO TECHNICIAN")?;
        held.copy_from_slice(text);
        Ok(())
    }

    /// Fills `from..from + len` with `fill` (a digest that cannot be taken).
    pub(crate) fn fill(&mut self, at: usize, len: usize, fill: u8) {
        self.reap();
        if let Some(held) = at
            .checked_sub(self.base)
            .and_then(|from| self.bytes.get_mut(from..from.checked_add(len)?))
        {
            held.fill(fill);
        }
    }

    /// Moves whole rows from the front to the log: at least `need` bytes, and a quarter of the
    /// window when that is more (so the log is written in pieces, not per row), to a row boundary,
    /// never past the pin. Returns whether `need` bytes were moved.
    fn make_room(&mut self, need: usize) -> Result<bool, String> {
        self.reap();
        let movable = self.movable();
        if movable < need {
            return Ok(false);
        }
        let from = self.handed_len();
        let want = need.max(self.window / 4).min(movable);
        let cut = match self
            .bytes
            .get(from + want.saturating_sub(1)..from + movable)
        {
            Some(tail) => want - 1 + tail.iter().position(|&b| b == b'\n').map_or(0, |at| at + 1),
            None => movable,
        }
        .min(movable);
        let Some(path) = self.log.clone() else {
            return Ok(false);
        };
        let Some(moving) = self.bytes.get(from..from + cut) else {
            return Ok(false);
        };
        let rows = moving.iter().filter(|&&b| b == b'\n').count() as u64;
        if let Some(archive) = self.archive.as_ref() {
            if !archive.submit_spill(path, moving.to_vec()) {
                return Ok(false);
            }
            self.handed.push_back((cut, rows));
            self.committed += cut;
            return Ok(true);
        }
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
        file.write_all(moving)
            .and_then(|_| file.sync_data())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.bytes.drain(..cut);
        self.base += cut;
        self.committed = self.base;
        self.moved_rows += rows;
        Ok(true)
    }

    /// Hands every whole row that may leave the window to the log now, in place of when the window is
    /// full: for a row that must not be in memory alone.
    pub(crate) fn hand_over_rows(&mut self) {
        let movable = self.movable();
        if movable > 0 {
            // One that fails leaves the rows in the window, as it does when the window is full.
            let _ = self.make_room(movable);
        }
    }

    /// The stream position up to which rows are handed to the log.
    pub(crate) fn handed_to(&self) -> usize {
        self.committed.max(self.base)
    }

    /// The log's path, rows and bytes when any row has been moved to it.
    pub(crate) fn moved(&self) -> Option<(&Path, u64, usize)> {
        let path = self.log.as_deref()?;
        (self.base > 0).then_some((path, self.moved_rows, self.base))
    }
}

pub fn operator_journal_push(journal: &mut OperatorJournal, row: String) -> Result<(), String> {
    let next = journal
        .bytes
        .len()
        .saturating_sub(journal.handed_len())
        .checked_add(row.len())
        .ok_or("operator journal size overflow; REPORT TO TECHNICIAN")?;
    if next > journal.window {
        let need = next - journal.window;
        // A log that cannot be written leaves the journal as full as one without a log.
        let moved = journal.make_room(need).unwrap_or(false);
        if !moved {
            journal.refused = journal.refused.saturating_add(1);
            return Err("operator journal exceeds 16 MiB; QUIT and start a new session".into());
        }
    }
    journal.bytes.extend_from_slice(row.as_bytes());
    Ok(())
}

/// The journal's fill for the monitor: bytes held, the window, and rows refused for room.
pub fn operator_journal_fill(journal: &OperatorJournal) -> crate::fill_monitor::FillSample {
    crate::fill_monitor::FillSample {
        used: journal.bytes.len() as u64,
        capacity: journal.window as u64,
        refused: journal.refused,
    }
}

/// The bytes held: the whole journal until a row has been moved, then the newest window of it.
pub fn operator_journal_bytes(journal: &OperatorJournal) -> &[u8] {
    &journal.bytes
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-journal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(JOURNAL_LOG_FILE)
    }

    fn row(n: usize) -> String {
        format!("ROW\t{n}\t{}\n", "x".repeat(n % 37))
    }

    /// A row with a 64-byte placeholder; the digest's stream position follows.
    fn placeholder_row(journal: &mut OperatorJournal, n: usize) -> usize {
        let head = format!("CONSOLE\t{n}\t");
        let at = journal.end() + head.len();
        operator_journal_push(journal, format!("{head}{}\n", "g".repeat(64))).unwrap();
        at
    }

    fn whole(journal: &OperatorJournal) -> Vec<u8> {
        let mut all = match journal.moved() {
            Some((path, _, _)) => std::fs::read(path).unwrap(),
            None => Vec::new(),
        };
        all.extend_from_slice(operator_journal_bytes(journal));
        all
    }

    // REQ: OA-REG-097
    #[test]
    fn the_log_and_the_window_are_the_journal_an_unbounded_one_holds_with_digests_filled_late() {
        let path = scratch("replay");
        let mut small = OperatorJournal::with_window(1_000);
        small.spill_to(&path);
        let mut reference = OperatorJournal::with_window(usize::MAX / 2);
        let mut waiting: Vec<usize> = Vec::new();
        for n in 0..6_000 {
            if n % 50 == 0 {
                // A digest left for later: its place is pinned until it is filled in.
                let at = placeholder_row(&mut small, n);
                assert_eq!(placeholder_row(&mut reference, n), at);
                waiting.push(at);
                small.set_pin(waiting.first().copied());
            } else {
                operator_journal_push(&mut small, row(n)).unwrap();
                operator_journal_push(&mut reference, row(n)).unwrap();
            }
            // The digests settle a few rows after they were left, oldest first.
            if n % 50 == 7 {
                let at = waiting.remove(0);
                let digest = format!("{n:064x}");
                small.patch(at, digest.as_bytes()).unwrap();
                reference.patch(at, digest.as_bytes()).unwrap();
                small.set_pin(waiting.first().copied());
            }
        }
        assert!(small.moved().is_some(), "the window was exceeded");
        assert!(operator_journal_bytes(&small).len() <= 1_000);
        assert_eq!(whole(&small), operator_journal_bytes(&reference));
        let (_, rows, bytes) = small.moved().unwrap();
        let log = std::fs::read(&path).unwrap();
        assert_eq!(log.len(), bytes);
        assert_eq!(rows, log.iter().filter(|&&b| b == b'\n').count() as u64);
        // Whole rows only.
        assert_eq!(log.last(), Some(&b'\n'));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // REQ: OA-REG-097
    #[test]
    fn a_row_with_a_digest_still_to_come_is_never_moved_and_a_full_window_refuses_until_it_is_filled(
    ) {
        let path = scratch("later");
        let mut journal = OperatorJournal::with_window(600);
        journal.spill_to(&path);
        operator_journal_push(&mut journal, row(1)).unwrap();
        let at = placeholder_row(&mut journal, 2);
        journal.set_pin(Some(at));
        // Rows after the pinned one fill the window; those before it may move.
        let mut pushed = 0;
        while operator_journal_push(&mut journal, row(pushed + 100)).is_ok() {
            pushed += 1;
            assert!(pushed < 1_000, "the window never refused");
        }
        assert!(
            journal.base <= at,
            "a pinned row was moved: base {} pin {at}",
            journal.base
        );
        assert!(operator_journal_bytes(&journal).len() <= 600);
        assert_eq!(operator_journal_fill(&journal).refused, 1);
        // The digest arrives in the window, where its place was.
        journal.patch(at, "d".repeat(64).as_bytes()).unwrap();
        assert!(String::from_utf8_lossy(operator_journal_bytes(&journal)).contains(&"d".repeat(64)));
        // Unpinned, the window moves rows again and takes the next one.
        journal.set_pin(None);
        operator_journal_push(&mut journal, row(5)).unwrap();
        assert!(journal.base > at, "the filled row moved to the log");
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(
            log.contains(&"d".repeat(64)),
            "the filled digest reached the log"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // REQ: OA-REG-097
    #[test]
    fn a_journal_with_no_log_keeps_its_hard_bound_and_a_patch_outside_it_is_refused() {
        let mut journal = OperatorJournal::with_window(100);
        operator_journal_push(&mut journal, "a".repeat(60)).unwrap();
        assert!(operator_journal_push(&mut journal, "b".repeat(60)).is_err());
        assert!(!journal.can_hold(41));
        assert!(journal.can_hold(40));
        assert_eq!(
            journal.patch(80, b"0123456789"),
            Err("operator journal digest outside the window; REPORT TO TECHNICIAN")
        );
        assert_eq!(journal.moved(), None);
    }

    // REQ: OA-REG-097
    #[test]
    fn three_hours_of_rows_hold_the_window_at_its_size() {
        let path = scratch("hours");
        let mut journal = OperatorJournal::with_window(64 * 1024);
        journal.spill_to(&path);
        // One entry a second for three hours, a row of about 100 bytes each.
        let mut largest = 0;
        for n in 0..10_800 {
            operator_journal_push(&mut journal, format!("CONSOLE\t{n}\t{}\n", "y".repeat(90)))
                .unwrap();
            largest = largest.max(operator_journal_bytes(&journal).len());
        }
        assert!(largest <= 64 * 1024);
        let (_, rows, _) = journal.moved().unwrap();
        assert_eq!(
            rows + operator_journal_bytes(&journal)
                .iter()
                .filter(|&&b| b == b'\n')
                .count() as u64,
            10_800
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
