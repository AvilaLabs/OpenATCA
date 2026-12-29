//! The writer's side of a log that goes on in a new file ([`crate::input_log_set`], OA-REG-076). Shell.
//!
//! Once a file has held [`FILE_EVERY_NS`] of the session, or half of what it may hold, the record that
//! the log goes on is written behind a cutoff. The thread that writes the log makes the next file where
//! it meets the record: under a name of its own, with its whole header, then linked to its number,
//! which fails if the number is taken, and only then the record in the old file. The step waits for
//! none of it. It learns at a later cutoff what came of it. If the file could not be made the old one
//! goes on, the strip says so from then on, and it is tried again after another such time.

use super::{
    create_new, durable_path, evidence_path, limits, lock, lock_unless_held, stop_path,
    EvidenceSink, FileLog, LogFile, Sink,
};
use crate::durable_sync::CallClock;
use crate::host_faults::{HostNotice, CLASS_NEXT_FILE};
use crate::input_log::{second_of, Evidence, LogInput, SessionLog};
use crate::input_log_set::{goes_on_record, is_training_record, numbered, NextHeader};
use crate::input_log_state_between::{between_path, Prefix};
use crate::runtime::state::session::Beside;
use crate::runtime::RegionalRuntime;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How much of a session one file of its log holds, in the session's time.
pub const FILE_EVERY_NS: i64 = 300 * 1_000_000_000;

/// How long the close sleeps before it looks again for what came of the last file.
const CLOSE_POLL: Duration = Duration::from_millis(1);

/// What came of the next file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Made {
    /// The log is in file `number` from here on.
    WentOn(u32),
    /// It could not be made, and the old one goes on.
    Not(String),
}

/// What the writer leaves of the last file asked for, in a place for each that reads it, so that
/// neither can empty the other's.
#[derive(Default)]
pub(super) struct Left {
    /// For the session, which takes it at a later cutoff.
    session: Mutex<Option<Made>>,
    /// For the evidence job behind the record: the number of the file, if it was made.
    job: Mutex<Option<u32>>,
}

/// Why a next file was not made.
#[derive(Debug)]
pub(crate) enum NotMade {
    /// There is a file of that number: another engine has gone on from this log.
    Taken(PathBuf),
    Failed(String),
}

/// A plain log's file, and what it needs to go on in the next.
// A7.2: cold struct, size guard waived; one per log.
pub(super) struct PlainFile {
    pub(super) file: File,
    /// The first file of the log, which names the others and the file operations at the test stall
    /// points.
    pub(super) log: PathBuf,
    adaptation: [u8; 32],
    training: bool,
    number: u32,
    /// Times each call of the making of a file apart, when a writer thread makes it.
    pub(super) clock: Option<CallClock>,
    pub(super) made: Arc<Left>,
}

impl PlainFile {
    /// `file`, to be file `number` of the log at `log`.
    fn later(file: File, log: &Path, adaptation: [u8; 32], number: u32, training: bool) -> Self {
        Self {
            number,
            training,
            ..Self::new(file, log, adaptation)
        }
    }

    pub(super) fn new(file: File, log: &Path, adaptation: [u8; 32]) -> Self {
        Self {
            file,
            log: log.to_path_buf(),
            adaptation,
            training: false,
            number: 0,
            clock: None,
            made: Arc::default(),
        }
    }

    /// Writes one record, and goes on in the next file where the record says so. When another engine
    /// has, the record is not written and the log ends before it.
    pub(super) fn write(&mut self, record: &[u8]) -> io::Result<usize> {
        crate::step_io::stall_point(&self.log, "input-log-write");
        self.training |= is_training_record(record);
        let Some((sequence, previous)) = goes_on_record(record) else {
            return self.file.write(record);
        };
        let header = NextHeader {
            file: self.number.saturating_add(1),
            training: self.training,
            sequence,
            previous,
        };
        let begin = || {
            if let Some(clock) = &self.clock {
                clock.begin();
            }
        };
        let made = match make_next(&self.log, &self.adaptation, &header, &begin) {
            Ok(next) => {
                // On disk before any record of the next file is.
                begin();
                self.file.write_all(record)?;
                self.file.sync_data()?;
                (self.file, self.number) = (next, header.file);
                Made::WentOn(header.file)
            }
            Err(NotMade::Failed(why)) => {
                self.file.write_all(record)?;
                Made::Not(why)
            }
            Err(NotMade::Taken(path)) => {
                return Err(io::Error::other(format!(
                    "another engine has gone on from this log in {}",
                    path.display()
                )))
            }
        };
        *lock(&self.made.job) = match made {
            Made::WentOn(number) => Some(number),
            Made::Not(_) => None,
        };
        *lock(&self.made.session) = Some(made);
        Ok(record.len())
    }
}

/// Makes the file of `log` that `header` is of: whole and on disk before it has its number, and its
/// name on disk when this returns. `begin` is called before each call on the disk.
pub(crate) fn make_next(
    log: &Path,
    adaptation: &[u8; 32],
    header: &NextHeader,
    begin: &dyn Fn(),
) -> Result<File, NotMade> {
    let path = numbered(log, header.file);
    let failed = |error: io::Error| NotMade::Failed(format!("{}: {error}", path.display()));
    let mut unnamed = path.clone().into_os_string();
    unnamed.push(format!(".new-{}", std::process::id()));
    let unnamed = PathBuf::from(unnamed);
    crate::step_io::stall_point(log, "input-log-next");
    begin();
    let mut file = create_new(&unnamed).map_err(NotMade::Failed)?;
    let linked = file
        .write_all(&header.bytes(adaptation))
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            begin();
            // seal-allow: names a file made above beside the log; reads nothing
            std::fs::hard_link(&unnamed, &path)
        });
    // The file has its number or none: this name is of no more use.
    let _ = std::fs::remove_file(&unnamed);
    match linked {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(NotMade::Taken(path))
        }
        linked => linked.map_err(failed)?,
    }
    crate::step_io::stall_point(log, "input-log-next-sync");
    begin();
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or_else(|| Path::new("."));
    if let Err(error) = oa_sealed::open(folder).and_then(|folder| folder.sync_all()) {
        // The number was taken by this call, and the old file goes on.
        let _ = std::fs::remove_file(&path);
        return Err(failed(error));
    }
    Ok(file)
}

/// The session's side of its log's files.
// A7.2: cold struct, size guard waived; one per log.
#[derive(Default)]
pub(super) struct Files {
    /// Whether this log goes on in a new file of itself. One that does not still does where a record
    /// given to it says so.
    on: bool,
    /// Whether the caller calls [`FileLog::frame_out`].
    framed: bool,
    /// A file is due and waits for the frame: the records and bytes in the old one when it fell due.
    due: Option<(u64, u64)>,
    /// Where the writer leaves what came of a file.
    made: Arc<Left>,
    /// A record that the log goes on was written and what came of it is not known.
    asked: bool,
    /// The session's time of the first second in the file, or since the last try.
    since_ns: Option<i64>,
    /// The number of the last file known to be made.
    number: u32,
    /// The states written beside the files.
    states: States,
    /// The records and bytes in the file, as of the last try.
    held: (u64, u64),
    /// Why the last try failed.
    failing: Option<String>,
    /// Whether the strip says that one did. A log this one goes on from may have left it standing.
    told: bool,
}

impl Files {
    pub(super) fn new(made: Arc<Left>) -> Self {
        Self {
            made,
            ..Self::default()
        }
    }
}

impl FileLog {
    /// From now on the log goes on in a new file each [`FILE_EVERY_NS`] of the session, and before one
    /// is full. Called before the first input.
    pub fn go_on_in_new_files(&mut self) {
        self.files.on = true;
    }

    /// As [`FileLog::create`], for a log whose files before `header`'s are already at `path`: it
    /// begins in the file that header is of (OA-REG-156). With `held`, from a state inside that
    /// file, it begins with the records and evidence the file had before the state.
    pub(crate) fn create_later(
        path: &Path,
        adaptation: [u8; 32],
        header: &NextHeader,
        held: Option<&Prefix>,
    ) -> Result<Self, String> {
        crate::log_stop::refuse_stale(&stop_path(path))?;
        let lock = crate::log_lock::hold(path)?;
        let number = numbered(path, header.file);
        let file = create_new(&number)?;
        crate::host_faults::note_panic_path(crate::host_faults::panic_path(path));
        let mut evidence = create_new(&evidence_path(&number))?;
        let sink = LogFile::Plain(PlainFile::later(
            file,
            path,
            adaptation,
            header.file,
            header.training,
        ));
        let mut head = match header.file {
            0 => crate::input_log::header(&adaptation).to_vec(),
            _ => header.bytes(&adaptation),
        };
        let mut at = (header.sequence, header.previous);
        if let Some(held) = held {
            head.extend_from_slice(&held.records);
            at = held.at;
            let written = evidence.write_all(&held.evidence);
            written
                .and_then(|()| evidence.sync_data())
                .map_err(|error| format!("write the evidence before the state: {error}"))?;
        }
        let session = SessionLog::later(Sink::new(sink), &head, at, limits())
            .map_err(|error| error.text())?;
        let evidence = EvidenceSink::Plain(evidence, evidence_path(&number));
        let beside = (durable_path(path), stop_path(path));
        let mut log = Self::over(session, evidence, beside);
        log.held = Some(lock);
        log.files.number = header.file;
        if let Some(held) = held {
            log.keep_brought(between_path(&number, held.at.0), held.state.clone());
        }
        Ok(log)
    }

    /// Takes over what a state holds beside its runtime, for the log that goes on from it.
    pub(crate) fn restore(&mut self, beside: Beside) {
        self.session.behind_shown = beside.behind_shown;
        self.beside = beside;
    }

    /// Says that the caller calls [`FileLog::frame_out`] when the frame of a cutoff has left: a file
    /// that is due is then begun there, and not inside the cutoff. Called before the first input.
    pub(crate) fn go_on_at_frame_out(&mut self) {
        self.files.framed = true;
    }

    /// The frame of the last cutoff has left, or there is nobody for it to go to: a file that is due
    /// is begun, and the state it begins with is taken (OA-REG-156).
    pub(crate) fn frame_out(&mut self, runtime: &mut RegionalRuntime) {
        if !self.files.framed {
            return;
        }
        self.look_for_state(runtime);
        if self.files.due.is_some() && self.session.stop().is_none() {
            let began = self.session.begin_input();
            let _ = self.apply_input(runtime, &LogInput::GoesOn, false);
            let state = self.take_state(runtime, self.files.number.saturating_add(1));
            self.file_begins(state);
            self.session.end_input(began);
        } else {
            self.state_between(runtime);
        }
    }

    /// Why the log could not go on in a new file at the last try; `None` when it could.
    pub(super) fn next_file_fault(&self) -> Option<String> {
        match &*lock(&self.files.made.session) {
            Some(Made::Not(why)) => Some(why.clone()),
            Some(Made::WentOn(_)) => None,
            None => self.files.failing.clone(),
        }
    }

    /// Before a cutoff: what came of the file last asked for. If it was not made the cutoff's frame says
    /// so, by a record of the log, and the first frame after one that was says it no more.
    pub(super) fn learn_next(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) {
        if let LogInput::HostNotice {
            class: CLASS_NEXT_FILE,
            value,
        } = input
        {
            self.files.told = *value != 0;
        }
        if second_of(input).is_none() {
            return;
        }
        // A try that failed while this log followed another was not said then, and is said now.
        let made = self.files.asked.then(|| self.take_made()).flatten();
        let failing = self.files.failing.is_some();
        let changed = failing != self.files.told && (failing || made.is_some());
        // A log that follows another holds the records of that one and no other.
        if changed && self.files.on && !self.session.is_rebuilding() {
            let notice = LogInput::HostNotice {
                class: CLASS_NEXT_FILE,
                value: i64::from(failing),
            };
            let _ = self.apply_input(runtime, &notice, false);
            self.files.told = failing;
        }
    }

    /// Takes what the writer has left of the file last asked for: whether it could not be made.
    fn take_made(&mut self) -> Option<bool> {
        let made = lock(&self.files.made.session).take()?;
        self.files.asked = false;
        self.files.failing = match made {
            Made::WentOn(number) => {
                self.files.number = number;
                None
            }
            Made::Not(why) => {
                self.session.log_mut().stay_in_file(self.files.held);
                Some(why)
            }
        };
        Some(self.files.failing.is_some())
    }

    /// At the close: a log that ends with the record that it goes on, in a file that could not be made,
    /// would be read as one whose last file is lost. The notice that the file was not made goes behind
    /// it. What came of the file is waited for until `by`, as the close waits for the writer.
    pub(super) fn close_in_file(&mut self, by: Instant) {
        // Where a frame waits for its digest, its record is behind that one already.
        if !self.files.asked || self.pending_len > 0 {
            return;
        }
        let not_made = loop {
            if let Some(not_made) = self.take_made() {
                break not_made;
            }
            let given_up = self.session.stop().is_some() || self.session.writer_abandoned();
            if given_up || Instant::now() >= by {
                return;
            }
            std::thread::sleep(CLOSE_POLL);
        };
        if !not_made || self.session.stop().is_some() {
            return;
        }
        let notice = HostNotice {
            class: CLASS_NEXT_FILE,
            value: 1,
        };
        let record = self.session.log().records();
        let input = LogInput::HostNotice {
            class: notice.class,
            value: notice.value,
        };
        if self.session.log_at_close(&input) {
            self.write_evidence(record, &Evidence::Done(notice.evidence()));
        }
    }

    /// Behind an input: has the log go on in a new file when it is due. For a caller that calls
    /// [`FileLog::frame_out`] it is only marked due, unless it is due again with no frame out since:
    /// then it is begun at once, before the file is full. An input that is the record that the log
    /// goes on, from a log this one follows, begins the file here.
    pub(super) fn go_on_if_due(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) {
        if matches!(input, LogInput::GoesOn) {
            // The file holds the session from the next cutoff on.
            self.files.since_ns = None;
            let state = self.followed_state(runtime);
            self.file_begins(state);
        } else if self.next_is_due(input) {
            if self.files.framed && self.files.due.is_none() {
                let (records, _, bytes, _) = self.session.fill();
                self.files.due = Some((records, bytes));
            } else {
                self.go_on(runtime);
            }
        }
    }

    /// Writes the record that the log goes on, and has the evidence go with it.
    fn go_on(&mut self, runtime: &mut RegionalRuntime) {
        let _ = self.apply_input(runtime, &LogInput::GoesOn, false);
        self.file_begins(None);
    }

    /// Behind the record that the log goes on: asks for the next file, with `state` to be written
    /// beside it if it is made.
    fn file_begins(&mut self, state: Option<Going>) {
        self.files.due = None;
        if self.session.stop().is_some() {
            return;
        }
        self.files.held = self.session.log_mut().begin_file();
        self.files.asked = true;
        self.evidence_goes_on(state);
    }

    fn next_is_due(&mut self, input: &LogInput) -> bool {
        let Some(now) = second_of(input).filter(|_| self.files.on) else {
            return false;
        };
        let since = *self.files.since_ns.get_or_insert(now);
        if self.files.asked || self.session.is_rebuilding() || self.session.stop().is_some() {
            return false;
        }
        let (records, max_records, bytes, max_bytes) = self.session.fill();
        let (tried_records, tried_bytes) = match (self.files.due, &self.files.failing) {
            (Some(at), _) => at,
            (None, Some(_)) => self.files.held,
            (None, None) => (0, 0),
        };
        // Half of what is left: a file that a failed try left half full is not tried at every cutoff,
        // and one still due is due again before it is full.
        let half = |used: u64, tried: u64, most: u64| {
            used.saturating_sub(tried) >= most.saturating_sub(tried) / 2
        };
        let every = crate::input_log_set::every_ns().unwrap_or(FILE_EVERY_NS);
        let due = now.saturating_sub(since) >= every
            || half(records, tried_records, max_records)
            || half(bytes, tried_bytes, max_bytes);
        if due {
            self.files.since_ns = Some(now);
        }
        due
    }

    /// The lines of the records after this one go to the evidence of the next file, if it was made,
    /// and `state` goes to be written. A file that was not made has no state.
    fn evidence_goes_on(&mut self, mut state: Option<Going>) {
        let file = Arc::clone(&self.evidence.file);
        let made = Arc::clone(&self.files.made);
        let log = self.evidence.log.clone();
        let abandoned = self.session.writer_abandoned();
        let job = Box::new(move || {
            let (Some(number), Some(log)) = (lock(&made.job).take(), log) else {
                return Ok(());
            };
            let next = numbered(&log, number);
            if let Some(state) = state.take() {
                state.hand_over(number);
            }
            let Some(mut out) = lock_unless_held(&file, abandoned) else {
                return Err(io::Error::other("the evidence file is held"));
            };
            out.flush()?;
            out.get_ref().sync_all()?;
            let path = evidence_path(&next);
            let next = create_new(&path).map_err(io::Error::other)?;
            *out = BufWriter::new(EvidenceSink::Plain(next, path));
            Ok(())
        });
        if let Err(error) = self.session.write_behind(job, 0) {
            self.session
                .stop_logging(format!("evidence write failed: {error}"));
        }
    }
}

#[cfg(test)]
#[path = "input_log_next_tests.rs"]
mod tests;

#[path = "input_log_state_file.rs"]
mod state;
pub(crate) use state::state_path;
use state::{Going, States};
