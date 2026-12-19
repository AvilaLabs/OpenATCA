//! The console's archive writer (OA-REG-097, OA-REG-116). Shell.
//!
//! The console keeps a record of its session beside the output: a report and a picture of every
//! frame, the rows of the frames the ring has let go, the rows of the journal the window has let
//! go, and the preferences of the controller who signs out. Each was written on the loop's own
//! thread, so a file that did not answer stopped the loop, and with it the picture. They are
//! written here instead, on a thread of their own, in the order the loop gave them.
//!
//! Nothing the loop does waits for this thread and nothing it does touches the disk. The queue
//! holds [`ARCHIVE_QUEUE_ITEMS`] items and, of them, frames are held to [`FRAME_QUEUE_BYTES`]
//! (a picture is large). What the queue cannot take, or the disk refuses, is counted and never
//! retried:
//!
//! - a frame whose files are not written is counted with its first and last sequence; the loop
//!   tells it on one console line at the first and at each doubling of the count, the row of the
//!   frame in `frames.log` says so when the log can be written, and the manifest says it;
//! - a row of `frames.log` that is lost is counted and told in the same way;
//! - the journal's window in memory is not overwritten until its spill is on disk (see
//!   [`crate::operator_journal`]): while a spill has not returned the window fills, the entries
//!   that no longer fit are refused at the journal's limit and counted, and the engine, the
//!   picture and the audit chain go on;
//! - a preference write the thread could not finish is counted with its reason and told.
//!
//! A session that is not live (a script, which runs as fast as the console can be driven) is
//! [`Archive::set_unpaced`]: a frame or an item the queue cannot take waits for room, for at most
//! [`ROOM_WAIT`], as the input log does for an unpaced run, because there a lost file is a loss with
//! nothing to be gained by it. A wait that passes the limit ends the waiting for good and the
//! session goes on as a paced one.
//!
//! At the close the writer is waited for within the close's one deadline, and what it has not
//! finished is named. A thread that is in a call the disk has not returned is left, not joined.

use crate::entry_chain_writer::ChainThread;
use crate::surveillance::MAX_FRAMES;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Items the queue holds. A frame is one item and a row of `frames.log` one more, a removal one,
/// a spill and a preference write one each; at one frame a second this is more than an hour
/// of a disk that does not answer, and an item is a few hundred bytes without a picture.
pub(crate) const ARCHIVE_QUEUE_ITEMS: usize = 4096;

/// The bytes of frames the queue holds. A picture at the largest the console draws (1920 by 1080,
/// three bytes a pixel, 6.2 MB) and its report (at most 512 KiB) make about 6.7 MB, so this is
/// nine frames. A frame the queue cannot take is not written and is told; it never costs a live
/// one.
pub(crate) const FRAME_QUEUE_BYTES: u64 = 64 * 1024 * 1024;

/// How long the close waits for the writer: the input log's own writer limit.
pub(crate) const ARCHIVE_DRAIN_LIMIT: Duration = crate::durable_sync::WRITER_WAIT;

/// How long a submit of an unpaced session waits for room in the queue: the input log's own limit.
const ROOM_WAIT: Duration = crate::durable_sync::WRITER_WAIT;

/// How often an unpaced submit looks for room.
const ROOM_LOOK: Duration = Duration::from_millis(1);

/// How often the close looks at the writer while it waits.
const ARCHIVE_DRAIN_LOOK: Duration = Duration::from_millis(5);

/// Sequences of frames not written kept for their row to mark. A sequence is kept from the
/// failure to the moment its row is written to `frames.log` or lost, so the most it holds is the
/// frames in the ring ([`MAX_FRAMES`]) and the rows waiting in the queue ([`ARCHIVE_QUEUE_ITEMS`]):
/// a burst of failures as long as the session forgets none.
const FAILED_KEPT: usize = MAX_FRAMES + ARCHIVE_QUEUE_ITEMS;

/// The label of what the writer is doing, for the close to name.
pub(crate) const FRAME_FILES: &str = "frame files";
pub(crate) const FRAMES_LOG: &str = "frames log";
pub(crate) const JOURNAL_LOG: &str = "operator journal log";
pub(crate) const PREFERENCES_FILE: &str = "preferences file";

/// What the writer's thread and the session both see.
struct Shared {
    scope: PathBuf,
    frame_bytes: AtomicU64,
    frames_failed: AtomicU64,
    first_failed: AtomicU64,
    last_failed: AtomicU64,
    failed_recent: Mutex<BTreeSet<u64>>,
    rows_lost: AtomicU64,
    removals_failed: AtomicU64,
    spilled: AtomicU64,
    spill_failures: AtomicU64,
    spill_broken: AtomicBool,
    prefs_failed: AtomicU64,
    prefs_reason: Mutex<String>,
    running: Mutex<&'static str>,
}

/// The writer. Cloned to the loop's holders (the ring, the journal and the runner); every clone
/// is the same thread. A7.2: cold struct; one per session.
#[derive(Clone)]
pub(crate) struct Archive {
    thread: Arc<Mutex<Option<ChainThread>>>,
    closed: Arc<AtomicBool>,
    /// Whether a full queue is waited out (a session that is not live) and not refused.
    unpaced: Arc<AtomicBool>,
    /// Whether a wait for room ran out: no later submit waits.
    starved: Arc<AtomicBool>,
    /// How long a submit waits for room, in milliseconds: [`ROOM_WAIT`], shorter in a test.
    room_wait_ms: Arc<AtomicU64>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Archive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Archive")
    }
}

impl Archive {
    /// A writer for files under `scope`; the thread starts at the first item.
    pub(crate) fn new(scope: &Path) -> Self {
        Self {
            thread: Arc::new(Mutex::new(None)),
            closed: Arc::new(AtomicBool::new(false)),
            unpaced: Arc::new(AtomicBool::new(false)),
            starved: Arc::new(AtomicBool::new(false)),
            room_wait_ms: Arc::new(AtomicU64::new(ROOM_WAIT.as_millis() as u64)),
            shared: Arc::new(Shared {
                scope: scope.to_path_buf(),
                frame_bytes: AtomicU64::new(0),
                frames_failed: AtomicU64::new(0),
                first_failed: AtomicU64::new(u64::MAX),
                last_failed: AtomicU64::new(0),
                failed_recent: Mutex::new(BTreeSet::new()),
                rows_lost: AtomicU64::new(0),
                removals_failed: AtomicU64::new(0),
                spilled: AtomicU64::new(0),
                spill_failures: AtomicU64::new(0),
                spill_broken: AtomicBool::new(false),
                prefs_failed: AtomicU64::new(0),
                prefs_reason: Mutex::new(String::new()),
                running: Mutex::new(""),
            }),
        }
    }

    /// From now on a full queue is waited out, for at most [`ROOM_WAIT`] each time, and not refused:
    /// for a session that runs as fast as it can be driven, which has no picture to keep live.
    pub(crate) fn set_unpaced(&self) {
        self.unpaced.store(true, Ordering::Release);
    }

    /// The instant a wait for room that begins now ends.
    fn room_deadline(&self) -> Instant {
        Instant::now() + Duration::from_millis(self.room_wait_ms.load(Ordering::Acquire))
    }

    /// Whether a submit that found no room may wait for it until `deadline`. A wait that runs out
    /// is the last: the queue is not being emptied.
    fn may_wait(&self, deadline: Instant) -> bool {
        if !self.unpaced.load(Ordering::Acquire) || self.starved.load(Ordering::Acquire) {
            return false;
        }
        if Instant::now() >= deadline {
            self.starved.store(true, Ordering::Release);
            return false;
        }
        std::thread::sleep(ROOM_LOOK);
        true
    }

    /// Hands `work` over; a paced session does not wait for the writer. `false` when the queue
    /// cannot take it (for an unpaced session, within [`ROOM_WAIT`]) or there is no thread.
    fn hand_over(&self, work: impl FnOnce(&Shared) + Send + 'static) -> bool {
        let work = Arc::new(Mutex::new(Some(work)));
        let deadline = self.room_deadline();
        loop {
            if self.closed.load(Ordering::Acquire) {
                return false;
            }
            let queued = {
                let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
                if thread.is_none() {
                    *thread = ChainThread::start_with(ARCHIVE_QUEUE_ITEMS).ok();
                }
                let (shared, work) = (Arc::clone(&self.shared), Arc::clone(&work));
                thread.as_ref().is_some_and(|thread| {
                    thread
                        .submit(Box::new(move || {
                            let taken = work.lock().unwrap_or_else(PoisonError::into_inner).take();
                            if let Some(work) = taken {
                                work(&shared);
                            }
                        }))
                        .is_ok()
                })
            };
            if queued {
                return true;
            }
            if !self.may_wait(deadline) {
                return false;
            }
        }
    }

    /// Queues a frame's two files. `false` when they will not be written: the bytes or the items
    /// the queue holds are spent, or there is no thread. The frame is then counted not written.
    pub(crate) fn submit_frame(&self, sequence: u64, report: Vec<u8>, ppm: Vec<u8>) -> bool {
        let size = (report.len() as u64).saturating_add(ppm.len() as u64);
        let deadline = self.room_deadline();
        loop {
            let held = self.shared.frame_bytes.fetch_add(size, Ordering::AcqRel);
            if held.saturating_add(size) <= FRAME_QUEUE_BYTES {
                break;
            }
            self.shared.frame_bytes.fetch_sub(size, Ordering::AcqRel);
            if !self.may_wait(deadline) {
                self.shared.note_frame_failed(sequence);
                return false;
            }
        }
        let queued = self.hand_over(move |shared| {
            shared.set_running(FRAME_FILES);
            crate::step_io::stall_point(&shared.scope, "archive-frame");
            let written = crate::operator::write_new(
                &shared.scope.join(format!("frame-{sequence:04}.txt")),
                &report,
            )
            .and_then(|()| {
                crate::operator::write_new(
                    &shared.scope.join(format!("frame-{sequence:04}.ppm")),
                    &ppm,
                )
            });
            if written.is_err() {
                shared.note_frame_failed(sequence);
            }
            shared.frame_bytes.fetch_sub(size, Ordering::AcqRel);
        });
        if !queued {
            self.shared.frame_bytes.fetch_sub(size, Ordering::AcqRel);
            self.shared.note_frame_failed(sequence);
        }
        queued
    }

    /// Queues the row of a frame the ring has let go, to `frames.log`, and after it the removal of
    /// the frame's files, as one job: the files go only once the row is on disk. A row that is not
    /// written (the disk refuses it, or the queue cannot take it) leaves the files where they are,
    /// counted in [`Archive::removals_failed`], so the hash of what they held is never the only
    /// copy lost. A frame whose files were not written is marked in its row. `false` when the row
    /// is lost.
    pub(crate) fn submit_log_row(&self, sequence: u64, row: String, files: [String; 2]) -> bool {
        let queued = self.hand_over(move |shared| {
            shared.set_running(FRAMES_LOG);
            crate::step_io::stall_point(&shared.scope, "archive-frames-log");
            let path = shared.scope.join(crate::operator_frames::FRAMES_LOG_FILE);
            let text = mark_not_written(row, shared.take_failed(sequence));
            if append_sync(&path, text.as_bytes()).is_err() {
                shared.rows_lost.fetch_add(1, Ordering::AcqRel);
                shared.note_files_kept(&files);
                return;
            }
            shared.set_running(FRAME_FILES);
            for name in files {
                // Removes a file this run wrote in its own output directory.
                match std::fs::remove_file(shared.scope.join(name)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => {
                        shared.removals_failed.fetch_add(1, Ordering::AcqRel);
                    }
                }
            }
        });
        if !queued {
            self.shared.rows_lost.fetch_add(1, Ordering::AcqRel);
            self.shared.forget_failed(sequence);
            self.shared.removals_failed.fetch_add(2, Ordering::AcqRel);
        }
        queued
    }

    /// Whether the files of frame `sequence` were not written and its row is still to be marked.
    pub(crate) fn frame_not_written(&self, sequence: u64) -> bool {
        self.shared.was_failed(sequence)
    }

    /// Queues `bytes`, the next rows of the journal, to its log at `path`. `false` when the spill
    /// will not be made, in which case the rows stay in the journal's window.
    pub(crate) fn submit_spill(&self, path: PathBuf, bytes: Vec<u8>) -> bool {
        if self.shared.spill_broken.load(Ordering::Acquire) {
            return false;
        }
        self.hand_over(move |shared| {
            shared.set_running(JOURNAL_LOG);
            crate::step_io::stall_point(&shared.scope, "archive-journal");
            // After a spill that failed none is made: the log would have a gap in it.
            if shared.spill_broken.load(Ordering::Acquire) {
                return;
            }
            match append_sync(&path, &bytes) {
                Ok(()) => {
                    shared
                        .spilled
                        .fetch_add(bytes.len() as u64, Ordering::AcqRel);
                }
                Err(_) => {
                    shared.spill_failures.fetch_add(1, Ordering::AcqRel);
                    shared.spill_broken.store(true, Ordering::Release);
                }
            }
        })
    }

    /// Queues the preference file's new text: a new file beside it, then the rename over it, so
    /// the file is the old one or the new one and never half of either.
    pub(crate) fn submit_preferences(&self, path: PathBuf, text: String) -> bool {
        self.hand_over(move |shared| {
            shared.set_running(PREFERENCES_FILE);
            crate::step_io::stall_point(&shared.scope, "archive-preferences");
            if let Err(reason) = write_whole(&path, text.as_bytes(), &shared.scope) {
                shared.prefs_failed.fetch_add(1, Ordering::AcqRel);
                *shared
                    .prefs_reason
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = reason;
            }
        })
    }

    /// Bytes of the journal's log that are on disk.
    pub(crate) fn spilled(&self) -> u64 {
        self.shared.spilled.load(Ordering::Acquire)
    }

    /// Whether a spill failed: the journal's log is not written any more.
    pub(crate) fn spill_broken(&self) -> bool {
        self.shared.spill_broken.load(Ordering::Acquire)
    }

    /// Spills that failed.
    pub(crate) fn spill_failures(&self) -> u64 {
        self.shared.spill_failures.load(Ordering::Acquire)
    }

    /// Frames whose files are not written: refused by the disk, or not taken by the queue.
    pub(crate) fn frames_failed(&self) -> u64 {
        self.shared.frames_failed.load(Ordering::Acquire)
    }

    /// The first and last sequence of a frame not written, when any.
    pub(crate) fn failed_span(&self) -> Option<(u64, u64)> {
        let first = self.shared.first_failed.load(Ordering::Acquire);
        (first != u64::MAX).then(|| (first, self.shared.last_failed.load(Ordering::Acquire)))
    }

    /// Rows of `frames.log` that are lost.
    pub(crate) fn rows_lost(&self) -> u64 {
        self.shared.rows_lost.load(Ordering::Acquire)
    }

    /// Frame files that could not be removed.
    pub(crate) fn removals_failed(&self) -> u64 {
        self.shared.removals_failed.load(Ordering::Acquire)
    }

    /// Preference writes that failed, and the reason of the last.
    pub(crate) fn prefs_failed(&self) -> (u64, String) {
        (
            self.shared.prefs_failed.load(Ordering::Acquire),
            self.shared
                .prefs_reason
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
    }

    /// Whether no item waits to be written.
    pub(crate) fn idle(&self) -> bool {
        self.thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(ChainThread::idle)
    }

    /// Items handed over and not yet written.
    pub(crate) fn pending(&self) -> u64 {
        self.thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(0, ChainThread::pending)
    }

    /// What the thread is doing or last did, for the close to name.
    pub(crate) fn running(&self) -> &'static str {
        *self
            .shared
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the queue to be written until `until`. `Err` with the items not written when it is
    /// not empty then: a thread still in a call on the disk is left, not joined, and nothing is
    /// handed to it after.
    pub(crate) fn drain_until(&self, until: Instant) -> Result<(), u64> {
        while !self.idle() && Instant::now() < until {
            std::thread::sleep(ARCHIVE_DRAIN_LOOK);
        }
        if self.idle() {
            return Ok(());
        }
        let unfinished = self.pending();
        self.closed.store(true, Ordering::Release);
        let taken = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = taken {
            drop(thread.abandon());
        }
        Err(unfinished)
    }
}

impl Shared {
    fn set_running(&self, label: &'static str) {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = label;
    }

    /// Counts a frame whose files are not written.
    fn note_frame_failed(&self, sequence: u64) {
        self.frames_failed.fetch_add(1, Ordering::AcqRel);
        self.first_failed.fetch_min(sequence, Ordering::AcqRel);
        self.last_failed.fetch_max(sequence, Ordering::AcqRel);
        let mut recent = self
            .failed_recent
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        recent.insert(sequence);
        while recent.len() > FAILED_KEPT {
            recent.pop_first();
        }
    }

    fn was_failed(&self, sequence: u64) -> bool {
        self.failed_recent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&sequence)
    }

    /// Whether the frame's files were not written; the sequence is let go, its row being written.
    fn take_failed(&self, sequence: u64) -> bool {
        self.failed_recent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&sequence)
    }

    fn forget_failed(&self, sequence: u64) {
        self.take_failed(sequence);
    }

    /// Counts the files of a frame left on disk because its row was not written.
    fn note_files_kept(&self, files: &[String; 2]) {
        let kept = files
            .iter()
            .filter(|name| self.scope.join(name).exists())
            .count();
        self.removals_failed
            .fetch_add(kept as u64, Ordering::AcqRel);
    }
}

/// `row` with the mark of a frame whose files are not written, when `failed`.
pub(crate) fn mark_not_written(row: String, failed: bool) -> String {
    if !failed {
        return row;
    }
    let mut text = row.trim_end_matches('\n').to_owned();
    text.push_str("\tfile_not_written\n");
    text
}

/// Appends `bytes` to the file at `path` and syncs them: the file this run creates in its own
/// output directory.
pub(crate) fn append_sync(path: &Path, bytes: &[u8]) -> Result<(), String> {
    oa_sealed::refuse(path)?;
    // seal-allow: append to the log this run creates in its own output directory, after path
    // refusal; the opened file is verified before writing.
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|()| file.sync_data())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes `bytes` as the whole of the file at `path`: a new file beside it, then the rename over
/// it, so the file is the old one or the new one and never half of either.
fn write_whole(path: &Path, bytes: &[u8], scope: &Path) -> Result<(), String> {
    oa_sealed::refuse(path)?;
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    let beside = PathBuf::from(name);
    match std::fs::remove_file(&beside) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    crate::operator::write_new(&beside, bytes)?;
    crate::step_io::stall_point(scope, "archive-preferences-rename");
    std::fs::rename(&beside, path).map_err(|e| e.to_string())
}

#[cfg(test)]
impl Archive {
    /// Tests: a shorter wait for room than [`ROOM_WAIT`].
    pub(crate) fn set_room_wait_for_test(&self, wait: Duration) {
        self.room_wait_ms
            .store(wait.as_millis() as u64, Ordering::Release);
    }
}

#[cfg(test)]
#[path = "archive_writer_tests.rs"]
mod tests;
