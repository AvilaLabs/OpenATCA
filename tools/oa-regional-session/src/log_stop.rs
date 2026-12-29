//! What a log that stopped before its session did leaves on disk (OA-REG-078, OA-REG-097). Shell.
//!
//! A log stops when its disk fails, is full, hangs or is only too slow, and the session goes on
//! without it. From then on what the log holds is a true record of the session up to one second and
//! says nothing of what came after, so whoever opens it later has to be told that it stopped. The
//! stop is stated once in one line ([`StopNote::line`]) and in several places, since no one of them
//! is written in every case:
//!
//! - the stop file beside the log (`<log>.stopped`, or `stopped.txt` in the folder of a rolling
//!   log), written and synced as soon as the stop is seen, on a thread that does nothing else: the
//!   log's own writer may be in a call that never returns, and the step waits for neither. It is
//!   what a crash after the stop leaves;
//! - the console's journal, which says it at the stop and, when the stop file could not be written,
//!   is put on the disk then;
//! - the manifest of the session's close, with the count of the inputs that were not logged; no
//!   `COMPLETE` marker goes with it but [`PARTIAL_MARKER`];
//! - the evidence file's own marks, when the disk still took them.
//!
//! [`known`] reads them all, for the replay, the bundle and the restart.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The first field of the line that states a stop, wherever it is written.
pub const NOTE_MARK: &str = "input_log_stopped";
/// The first field of the journal's row of a stop: the log's file name and the line follow.
pub const JOURNAL_MARK: &str = "INPUT_LOG";
/// The first line of a stop file.
const STOP_HEADER: &str = "OA_INPUT_LOG_STOP\t1";
/// The stop file of a rolling log, in its folder.
pub const STOP_FILE: &str = "stopped.txt";
/// The marker of a session that closed in order with a log that had stopped, in the place of
/// `COMPLETE`: the manifest's hash, then the line of the stop.
pub const PARTIAL_MARKER: &str = "CLOSED_LOG_PARTIAL";
/// How long after a stop file could not be written it is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(10);
/// How long the write of a stop file may take before it is taken for one that will not end.
pub(crate) const WRITE_LATE: Duration = Duration::from_secs(10);
/// How long a close waits for a stop file it began itself with no time left.
const WRITE_GRACE: Duration = Duration::from_millis(500);
/// The end of an evidence file that is looked through for its stop mark: the marks are its last
/// lines, and a line of the evidence is under 600 bytes.
const EVIDENCE_END: u64 = 64 * 1024;
/// The most of a stop file that is read: it is one line and its header.
const STOP_FILE_MAX: u64 = 64 * 1024;

/// The stop file beside a plain log.
pub fn stop_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".stopped");
    PathBuf::from(name)
}

/// The stop file a reader of `log` looks for: that of the folder for a chunk of a rolling log,
/// packed or unpacked, and the one beside it for any other.
fn stop_file_of(log: &Path) -> PathBuf {
    if crate::input_log_file::is_chunk(log) {
        log.with_file_name(STOP_FILE)
    } else {
        stop_path(log)
    }
}

/// The journal of a console session, which has one of two names: the first when the session closed.
const JOURNALS: [&str; 2] = ["operator.tsv", crate::operator_journal::JOURNAL_LOG_FILE];

/// The files beside `log` that would say how its session ended and are not there, as a line of a
/// replay's report: `None` when the one that says it all is. That is the manifest of its close for a
/// session with a `console`, which has a journal and an entry chain as well; the manifest of a
/// recorded run names no log, and its log has the line of its own close beside it.
pub(crate) fn not_found(log: &Path, console: bool) -> Option<String> {
    let is_there = |name: &str| oa_sealed::open_regular(&log.with_file_name(name)).is_ok();
    let mut missing = Vec::new();
    if console {
        if crate::cli::manifest_beside(log).is_some() {
            return None;
        }
        missing.push(if is_there("manifest.tsv") {
            "manifest.tsv (the one there is of another log)".to_owned()
        } else {
            "manifest.tsv".to_owned()
        });
        if !JOURNALS.iter().any(|name| is_there(name)) {
            missing.push(JOURNALS.join(" or "));
        }
        if !is_there(crate::operator::ENTRY_AUDIT_FILE) {
            missing.push(crate::operator::ENTRY_AUDIT_FILE.to_owned());
        }
    } else {
        let closed = crate::operator::log_file_name(&if crate::input_log_file::is_chunk(log) {
            log.with_file_name(crate::input_log_file::DURABLE_FILE)
        } else {
            crate::input_log_file::durable_path(log)
        });
        if is_there(&closed) {
            return None;
        }
        missing.push(closed);
    }
    let stop_file = stop_file_of(log);
    if read_stop_file(&stop_file).is_none() {
        missing.push(crate::operator::log_file_name(&stop_file));
    }
    Some(format!(
        "LOOKED FOR BESIDE THE LOG AND NOT FOUND: {}; WHAT THEY WOULD SAY OF HOW THE SESSION ENDED IS NOT KNOWN",
        missing.join(", ")
    ))
}

/// `at_ns`, nanoseconds of the session's time, as hours, minutes and seconds (UTC).
pub fn clock(at_ns: i64) -> String {
    let second = at_ns.div_euclid(1_000_000_000).rem_euclid(86_400);
    let (hour, minute, second) = (second / 3_600, second / 60 % 60, second % 60);
    format!("{hour:02}:{minute:02}:{second:02}")
}

/// A log that stopped: what it holds and what it does not.
// A7.2: cold struct, size guard waived; one per stopped log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopNote {
    /// The records the log holds; `None` when the stop is known and nothing more of it is.
    pub records: Option<u64>,
    /// The inputs applied without a record. Known at the close only: a session that was killed
    /// after the stop applied more than any note of it could say.
    pub unlogged: Option<u64>,
    /// The session's time of the last second known to be on disk.
    pub on_disk_ns: Option<i64>,
    /// The session's time of the second in which the stop was met.
    pub at_ns: Option<i64>,
    pub reason: String,
}

impl StopNote {
    /// The line that states the stop, without its end: the mark, the records kept, the inputs not
    /// logged, the last second on disk and the second of the stop in nanoseconds and again as a
    /// time of day, and the reason, separated by tabs; `-` for what is not known.
    pub fn line(&self) -> String {
        let count = |n: Option<u64>| n.map_or_else(|| "-".to_owned(), |n| n.to_string());
        let ns = |n: Option<i64>| n.map_or_else(|| "-".to_owned(), |n| n.to_string());
        let time = |n: Option<i64>| n.map_or_else(|| "-".to_owned(), clock);
        let reason: String = self
            .reason
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        format!(
            "{NOTE_MARK}\t{}\t{}\t{}\t{}\t{}\t{}\t{reason}",
            count(self.records),
            count(self.unlogged),
            ns(self.on_disk_ns),
            ns(self.at_ns),
            time(self.on_disk_ns),
            time(self.at_ns),
        )
    }

    /// The stop `line` states; `None` when it is not such a line, or not a whole one.
    pub fn parse(line: &str) -> Option<Self> {
        fn field<T: std::str::FromStr>(text: &str) -> Option<Option<T>> {
            if text == "-" {
                return Some(None);
            }
            text.parse().ok().map(Some)
        }
        let mut fields = line.splitn(8, '\t');
        if fields.next() != Some(NOTE_MARK) {
            return None;
        }
        let (records, unlogged) = (field(fields.next()?)?, field(fields.next()?)?);
        let (on_disk_ns, at_ns) = (field(fields.next()?)?, field(fields.next()?)?);
        let reason = fields.nth(2)?.to_owned();
        Some(Self {
            records,
            unlogged,
            on_disk_ns,
            at_ns,
            reason,
        })
    }

    /// The stop in words: when, why, what was kept, what was not logged and what is on disk.
    pub fn text(&self) -> String {
        let at = self
            .at_ns
            .map_or_else(String::new, |at| format!(" AT {}", clock(at)));
        let kept = self.records.map_or_else(
            || "the records it kept are not stated".to_owned(),
            |n| format!("{n} records kept"),
        );
        let lost = self.unlogged.map_or_else(
            || "the inputs after them were not logged and were not counted".to_owned(),
            |n| format!("{n} inputs after them not logged"),
        );
        let disk = self.on_disk_ns.map_or_else(
            || "how much was on disk is not known".to_owned(),
            |at| format!("on disk to {}", clock(at)),
        );
        format!(
            "INPUT LOG STOPPED{at} ({}): {kept}, {lost}; {disk}",
            self.reason
        )
    }
}

/// Where the stop file stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// No stop has been seen.
    Idle,
    /// The thread is on it, since then.
    Writing(Instant),
    /// It is written and synced.
    Written,
    /// It could not be written, for this reason, as of then.
    Failed(Instant, String),
}

/// What the thread that writes the file and the step share: the step reads where it stands, and
/// neither holds the lock across a call on a file.
struct Shared {
    progress: Mutex<Progress>,
    done: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, progress: Progress) {
        *self.lock() = progress;
        self.done.notify_all();
    }
}

/// The stop file of one log.
// A7.2: cold struct, size guard waived; one per run.
pub(crate) struct StopFile {
    path: PathBuf,
    shared: Arc<Shared>,
    /// The file once it could be made: a later try writes the same one again. Only the one thread
    /// that is writing takes it.
    file: Arc<Mutex<Option<File>>>,
}

impl StopFile {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            shared: Arc::new(Shared {
                progress: Mutex::new(Progress::Idle),
                done: Condvar::new(),
            }),
            file: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn progress(&self) -> Progress {
        self.shared.lock().clone()
    }

    /// Whether [`StopFile::write`] would start a thread now: nothing was written yet, or it failed
    /// a while ago or, at the close, which tries once more, at all.
    pub(crate) fn wanted(&self, closing: bool) -> bool {
        match &*self.shared.lock() {
            Progress::Idle => true,
            Progress::Failed(at, _) => closing || at.elapsed() >= RETRY_AFTER,
            Progress::Writing(_) | Progress::Written => false,
        }
    }

    /// Writes `note` on a thread of its own and returns at once.
    pub(crate) fn write(&self, note: &StopNote) {
        self.shared.set(Progress::Writing(Instant::now()));
        let (path, text) = (
            self.path.clone(),
            format!("{STOP_HEADER}\n{}\n", note.line()),
        );
        let (shared, file) = (Arc::clone(&self.shared), Arc::clone(&self.file));
        let started = std::thread::Builder::new()
            .name("log-stop".into())
            .spawn(move || {
                shared.set(match write_stop(&path, &file, &text) {
                    Ok(()) => Progress::Written,
                    Err(reason) => Progress::Failed(Instant::now(), reason),
                });
            });
        if let Err(error) = started {
            self.shared
                .set(Progress::Failed(Instant::now(), error.to_string()));
        }
    }

    /// The wait of the one who marks the log closed for the file to be written or to have failed, for half
    /// of what is left until `deadline`: who sees the log closed is to see that it stopped (OA-REG-139).
    pub(crate) fn settled(&self, deadline: Instant) -> impl FnOnce() + Send + 'static {
        let shared = Arc::clone(&self.shared);
        let left = deadline.saturating_duration_since(Instant::now()) / 2;
        move || {
            let writing = |progress: &mut Progress| matches!(progress, Progress::Writing(_));
            drop(shared.done.wait_timeout_while(shared.lock(), left, writing));
        }
    }

    /// Waits until `deadline` for the thread to have written the file or failed, and no longer than
    /// [`WRITE_LATE`] after it began: a write that began when the log stopped, long ago, is not
    /// waited for again. One that has just begun has [`WRITE_GRACE`] whatever the deadline, so that a
    /// close another file used up does not say of a disk that answers that it did not. `Err` says why
    /// there is no file.
    pub(crate) fn wait_until(&self, deadline: Instant) -> Result<(), String> {
        let mut progress = self.shared.lock();
        loop {
            let left = match &*progress {
                Progress::Written => return Ok(()),
                Progress::Idle => return Err("it was not begun".to_owned()),
                Progress::Failed(_, reason) => return Err(reason.clone()),
                Progress::Writing(since) => {
                    let late = since.checked_add(WRITE_LATE).unwrap_or(deadline);
                    let least = since.checked_add(WRITE_GRACE).unwrap_or(deadline);
                    let by = deadline.max(least).min(late);
                    by.saturating_duration_since(Instant::now())
                }
            };
            if left.is_zero() {
                return Err("the disk did not answer".to_owned());
            }
            progress = self
                .shared
                .done
                .wait_timeout(progress, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// Makes the stop file, or takes the one an earlier try made, and leaves it with `text`, synced
/// with its directory. A file that could be made and not written stays: an empty one still says
/// that the log stopped.
fn write_stop(path: &Path, file: &Mutex<Option<File>>, text: &str) -> Result<(), String> {
    crate::step_io::stall_point(path, "log-stop-write");
    let mut slot = file.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = Some(crate::input_log_file::create_new(path)?);
    }
    let Some(file) = slot.as_mut() else {
        return Err("the file could not be made".to_owned());
    };
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.set_len(0))
        .and_then(|()| file.write_all(text.as_bytes()))
        .and_then(|()| file.sync_all())
        .map_err(|error| error.to_string())?;
    oa_sealed::open(folder(path))
        .and_then(|folder| folder.sync_all())
        .map_err(|error| format!("its folder: {error}"))
}

/// The folder `path` is in.
fn folder(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Refuses to begin a log whose stop file is there already: it is of another log, and the new one
/// would be taken for one that stopped. A path the guard refuses is refused with the guard's reason.
pub(crate) fn refuse_stale(stop: &Path) -> Result<(), String> {
    oa_sealed::refuse(stop)?;
    // A name that is there and is not a file is refused too: the stop file could not be made there.
    match oa_sealed::open_regular(stop) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(format!(
            "create {}: the stop file of an earlier log is there; move it with that log",
            stop.display()
        )),
    }
}

/// What the stop file at `path` says: `None` when there is none. One that cannot be read or was
/// cut off by a crash still says that the log stopped.
pub fn read_stop_file(path: &Path) -> Option<StopNote> {
    let mut bytes = Vec::new();
    match oa_sealed::open_regular(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => {}
        // What was read before an error is looked at as the whole of it would be.
        Ok((file, _)) => drop(file.take(STOP_FILE_MAX).read_to_end(&mut bytes)),
    }
    let text = String::from_utf8_lossy(&bytes);
    let whole = text
        .strip_prefix(STOP_HEADER)
        .and_then(|rest| rest.strip_prefix('\n'))
        // A line with no end was cut off, wherever that was.
        .and_then(|rest| rest.split_once('\n'))
        .and_then(|(line, _)| StopNote::parse(line));
    Some(whole.unwrap_or_else(|| StopNote {
        reason: "not stated: the stop file is not a whole one".to_owned(),
        ..StopNote::default()
    }))
}

/// The row of the journal for the stop of `log`, with its end.
pub(crate) fn journal_row(log: &str, note: &StopNote) -> String {
    format!("{JOURNAL_MARK}\t{log}\t{}\n", note.line())
}

/// The last row about `log` in the journal of the session at `journal`.
fn in_journal(journal: &Path, log: &str) -> Option<StopNote> {
    let (file, _) = oa_sealed::open_regular(journal).ok()?;
    let prefix = format!("{JOURNAL_MARK}\t{log}\t");
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let (mut row, mut found) = (Vec::new(), None);
    loop {
        row.clear();
        match reader.read_until(b'\n', &mut row) {
            Ok(0) | Err(_) => return found,
            Ok(_) => {}
        }
        if row.starts_with(prefix.as_bytes()) && row.ends_with(b"\n") {
            let text = String::from_utf8_lossy(&row);
            let line = text.trim_end_matches('\n').get(prefix.len()..);
            found = line.and_then(StopNote::parse).or(found);
        }
    }
}

/// What the marks at the end of the evidence of `log` say.
fn in_evidence(log: &Path) -> Option<StopNote> {
    // They are in the evidence of the last file the log went on in.
    let last = crate::input_log_set::files_of(log).last()?.ok()?.0;
    let last = crate::input_log_file::evidence_path(&last);
    let (mut file, length) = oa_sealed::open_regular(&last).ok()?;
    file.seek(SeekFrom::Start(length.saturating_sub(EVIDENCE_END)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(EVIDENCE_END).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut note: Option<StopNote> = None;
    for line in text.lines() {
        let mut fields = line.splitn(3, '\t');
        let (mark, count) = (fields.next(), fields.next());
        let count = count.and_then(|count| count.parse().ok());
        if mark == Some(crate::input_log_file::STOP_MARK) {
            note = Some(StopNote {
                records: count,
                reason: fields.next().unwrap_or("not stated").to_owned(),
                ..StopNote::default()
            });
        } else if mark == Some(crate::input_log_file::UNLOGGED_MARK) {
            if let Some(note) = note.as_mut() {
                note.unlogged = count;
            }
        }
    }
    note
}

/// Whether `log` stopped before its session did, from everything a session leaves beside its log:
/// what [`stated`] reads, and the marks in the evidence. `None` when none of them says so.
pub fn known(log: &Path) -> Option<StopNote> {
    let marks = in_evidence(log);
    let Some(mut note) = stated(log) else {
        return marks;
    };
    if let Some(marks) = marks {
        if note.records.is_none() {
            note = marks;
        } else if note.unlogged.is_none() {
            note.unlogged = marks.unlogged;
        }
    }
    Some(note)
}

/// The stop of `log` as the files that state it say: the manifest of the session's close when it is
/// this log's, which has the last word on the counts, then the stop file, then the journal.
/// `log` may be a chunk of a rolling log, whose stop file is that of the folder.
pub fn stated(log: &Path) -> Option<StopNote> {
    let beside = folder(log);
    let name = crate::operator::log_file_name(log);
    let closed = crate::cli::manifest_beside(log)
        .and_then(|manifest| manifest.lines().find_map(StopNote::parse));
    let stop_file = read_stop_file(&stop_file_of(log));
    let whole = stop_file.clone().filter(|note| note.records.is_some());
    let journal = || {
        JOURNALS
            .iter()
            .find_map(|file| in_journal(&beside.join(file), &name))
    };
    closed.or(whole).or_else(journal).or(stop_file)
}

#[cfg(test)]
#[path = "log_stop_tests.rs"]
mod tests;
