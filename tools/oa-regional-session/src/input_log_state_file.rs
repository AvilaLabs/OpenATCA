//! The state a new file of a log begins with (OA-REG-156): `<log>.000007.state` is the session just
//! before the first record of file 7. The session encodes it when that cutoff's frame has left and a
//! thread of its own hashes and writes it, which never holds the session, the log's writer or its
//! queue. Nothing of it goes into the log, and the log stays the record. A served log also takes a
//! state between its files ([`crate::input_log_state_between`]), of which the newest two are kept.
//! Shell (B1, B3, B7).

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use super::{lock, lock_unless_held, EvidenceSink, FileLog, FILE_EVERY_NS};
use crate::host_faults::CLASS_STATE_OLD;
use crate::input_log::{second_of, LogInput};
use crate::input_log_file::create_new;
use crate::input_log_set::{numbered, states_every_ns};
use crate::input_log_state_between::between_path;
use crate::runtime::state::session::{encode_into, seal, Position};
use crate::runtime::RegionalRuntime;

/// A state is written in pieces of this many bytes, each synced, so that the disk never has more of
/// it at once to take.
const PIECE: usize = 1 << 20;
const MINUTE_NS: i64 = 60_000_000_000;

/// Where the state that file `number` of `log` begins with is written.
pub(crate) fn state_path(log: &Path, number: u32) -> PathBuf {
    let mut name = numbered(log, number).into_os_string();
    name.push(".state");
    PathBuf::from(name)
}

/// What the session and the thread that writes share.
#[derive(Default)]
struct Shared {
    /// The one buffer, while no state is being written.
    buffer: Mutex<Vec<u8>>,
    busy: AtomicBool,
    /// The same for a state inside a file, so that one of those never leaves a file without the
    /// state it begins with.
    between_buffer: Mutex<Vec<u8>>,
    between_busy: AtomicBool,
    /// The receipt time of the cutoff of the newest state written.
    written_ns: Mutex<Option<i64>>,
    failed: AtomicU64,
    /// The states between files there are on disk, the oldest first.
    kept: Mutex<Vec<PathBuf>>,
    /// Those of them that could not be removed.
    unremoved: AtomicU64,
    /// Tests: the bytes the disk has room for, 0 for no limit.
    #[cfg(test)]
    room: std::sync::atomic::AtomicUsize,
}

/// The one state being made: its buffer is given back when it is dropped, written or not.
pub(super) struct Taken {
    bytes: Vec<u8>,
    number: u32,
    path: PathBuf,
    cutoff_ns: i64,
    /// The bytes of the file before the next record, 0 for the state the file begins with.
    offset: u64,
    /// The evidence of a state between files, which is on disk before the state has its name.
    evidence: Option<File>,
    /// A state inside a file.
    between: bool,
    shared: Arc<Shared>,
}

impl Drop for Taken {
    fn drop(&mut self) {
        let (buffer, busy) = self.shared.slot(self.between);
        *lock(buffer) = std::mem::take(&mut self.bytes);
        busy.store(false, Ordering::Release);
    }
}

impl Shared {
    /// The buffer of the states of one kind, and whether one of them is being written.
    fn slot(&self, between: bool) -> (&Mutex<Vec<u8>>, &AtomicBool) {
        match between {
            true => (&self.between_buffer, &self.between_busy),
            false => (&self.buffer, &self.busy),
        }
    }
}

/// A state on its way to the thread.
pub(super) struct Going(Sender<Job>, Taken);

impl Going {
    /// The log went on in file `number`: the state is written, if it is that file's.
    pub(super) fn hand_over(self, number: u32) {
        let Self(thread, taken) = self;
        if taken.number == number {
            // A thread that has ended takes nothing, and the buffer comes back.
            let _ = thread.send(Job::Write(taken));
        }
    }
}

/// The session's side of its states.
#[derive(Default)]
pub(super) struct States {
    shared: Arc<Shared>,
    thread: Option<Sender<Job>>,
    /// Whether the session has been asked at its start if it can be written.
    looked: bool,
    /// It cannot: it has a part that is not written, and has said so.
    off: bool,
    /// The nanoseconds between two states inside a file, 0 for none.
    every_ns: i64,
    /// The log follows another, and takes the states between its files all the same.
    follows: bool,
    /// The receipt time of the newest state taken.
    taken_ns: Option<i64>,
    /// A state inside a file has been taken: until then one is due at once.
    between_taken: bool,
    /// The receipt time of the first cutoff of this session.
    begun_ns: Option<i64>,
    /// The minutes the strip says the newest state is old, 0 for no such line.
    told: i64,
    skipped: u64,
    /// Those of them a followed log had no state for, not yet said.
    unsaid: u64,
}

impl States {
    /// The buffer, unless the last state of this kind is still being written.
    fn claim(
        &mut self,
        (number, between): (u32, bool),
        path: PathBuf,
        cutoff_ns: i64,
    ) -> Option<Taken> {
        let (buffer, busy) = self.shared.slot(between);
        if busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(Taken {
            between,
            bytes: std::mem::take(&mut *lock(buffer)),
            number,
            path,
            cutoff_ns,
            offset: 0,
            evidence: None,
            shared: Arc::clone(&self.shared),
        })
    }

    fn thread(&mut self) -> Option<Sender<Job>> {
        if self.thread.is_none() {
            let (send, receive) = channel::<Job>();
            let shared = Arc::clone(&self.shared);
            std::thread::Builder::new()
                .name("oa-state".to_owned())
                .spawn(move || receive.into_iter().for_each(|job| job.done(&shared)))
                .ok()?;
            self.thread = Some(send);
        }
        self.thread.clone()
    }
}

/// What the state's thread is given to do.
enum Job {
    Write(Taken),
    /// The state at the first path, in another log's folder, to be beside this one at the second.
    Bring(PathBuf, PathBuf),
    /// The state inside a file that this log began from, to be one of its own at this path.
    Keep(PathBuf, Vec<u8>),
}

impl Job {
    fn done(self, shared: &Shared) {
        match self {
            Self::Write(taken) => write(taken),
            Self::Keep(to, bytes) => {
                let kept = put(&to, &bytes, shared).and_then(|()| read_back(&to, &bytes));
                match kept {
                    Ok(()) => keep_two(shared, to),
                    Err(why) => eprintln!(
                        "session state {} not copied: {why}; REPORT TO TECHNICIAN",
                        to.display()
                    ),
                }
            }
            Self::Bring(from, to) => {
                let brought = oa_sealed::read(&from).map_err(|error| error.to_string());
                if let Err(why) = brought.and_then(|bytes| put(&to, &bytes, shared)) {
                    eprintln!(
                        "session state {} not copied: {why}; REPORT TO TECHNICIAN",
                        from.display()
                    );
                }
            }
        }
    }
}

/// Hashes and writes one state. A failure leaves no file, is counted and is said on the error
/// stream; the next one is another.
fn write(mut taken: Taken) {
    taken.bytes = seal(std::mem::take(&mut taken.bytes));
    let between = taken.between;
    let synced = taken
        .evidence
        .take()
        .map_or(Ok(()), |file| file.sync_data());
    let put = synced
        .map_err(|error| format!("its evidence did not reach the disk: {error}"))
        .and_then(|()| put(&taken.path, &taken.bytes, &taken.shared))
        .and_then(|()| match between {
            true => read_back(&taken.path, &taken.bytes),
            false => Ok(()),
        });
    match put {
        Ok(()) => {
            *lock(&taken.shared.written_ns) = Some(taken.cutoff_ns);
            if between {
                keep_two(&taken.shared, taken.path.clone());
            }
        }
        Err(why) => {
            taken.shared.failed.fetch_add(1, Ordering::AcqRel);
            eprintln!(
                "session state {} not written: {why}; REPORT TO TECHNICIAN",
                taken.path.display()
            );
        }
    }
}

/// Whether the file at `path` reads back as `bytes`, which end with their digest.
fn read_back(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let held = oa_sealed::read(path).map_err(|error| format!("read back: {error}"))?;
    match held == bytes {
        true => Ok(()),
        false => Err("it does not read back as it was written".to_owned()),
    }
}

/// Adds the state at `path`, whole and on disk, to those kept, and removes what now has two newer.
/// One that cannot be removed is counted, said and left.
fn keep_two(shared: &Shared, path: PathBuf) {
    let mut kept = lock(&shared.kept);
    kept.push(path);
    while kept.len() > 2 {
        let old = kept.remove(0);
        if let Err(error) = std::fs::remove_file(&old) {
            let count = shared.unremoved.fetch_add(1, Ordering::AcqRel) + 1;
            eprintln!(
                "session state {} not removed: {error} ({count} left); REPORT TO TECHNICIAN",
                old.display()
            );
        }
    }
}

/// Tests: the disk has room for only so much of a state.
#[cfg(test)]
fn room_left(shared: &Shared, written: usize) -> Result<(), String> {
    match shared.room.load(Ordering::Acquire) {
        0 => Ok(()),
        room if written <= room => Ok(()),
        _ => Err("no space left on device".to_owned()),
    }
}

#[cfg(not(test))]
fn room_left(_: &Shared, _: usize) -> Result<(), String> {
    Ok(())
}

/// Puts a state under its name: whole and on disk before it has it.
fn put(path: &Path, bytes: &[u8], shared: &Shared) -> Result<(), String> {
    let mut unnamed = path.as_os_str().to_owned();
    unnamed.push(format!(".new-{}", std::process::id()));
    let unnamed = PathBuf::from(unnamed);
    let at = |label| crate::step_io::stall_point(path, label);
    let failed = |error: std::io::Error| error.to_string();
    at("state-create");
    let mut file = create_new(&unnamed)?;
    let linked = (|| -> Result<(), String> {
        let mut written = 0;
        for piece in bytes.chunks(PIECE) {
            at("state-piece");
            written += piece.len();
            room_left(shared, written)?;
            file.write_all(piece).map_err(failed)?;
            file.sync_data().map_err(failed)?;
        }
        file.sync_all().map_err(failed)?;
        at("state-link");
        // seal-allow: names a file made above beside the log; reads nothing
        std::fs::hard_link(&unnamed, path).map_err(failed)
    })();
    // The file has its name or none: this one is of no more use.
    let _ = std::fs::remove_file(&unnamed);
    linked?;
    at("state-folder");
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or_else(|| Path::new("."));
    oa_sealed::open(folder)
        .and_then(|folder| folder.sync_all())
        .map_err(|error| {
            let _ = std::fs::remove_file(path);
            error.to_string()
        })
}

impl FileLog {
    /// Has the state of file `number`, read at `from` in another log's folder, copied beside this log
    /// (OA-REG-156), so that the next standby needs that folder for no state.
    pub(crate) fn bring_state(&mut self, from: PathBuf, number: u32) {
        let Some(log) = self.evidence.log.as_deref() else {
            return;
        };
        let to = state_path(log, number);
        if to != from {
            if let Some(thread) = self.files.states.thread() {
                // A thread that has ended takes nothing, and the list's path is used.
                let _ = thread.send(Job::Bring(from, to));
            }
        }
    }

    /// Before a cutoff of a session that writes states: when the newest is older than two files'
    /// time, a record of the log puts its age on the strip, and one takes it off when there is a
    /// newer.
    pub(crate) fn learn_state(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) {
        if let LogInput::HostNotice {
            class: CLASS_STATE_OLD,
            value,
        } = input
        {
            self.files.states.told = *value;
        }
        let Some(now) = second_of(input) else {
            return;
        };
        let states = &mut self.files.states;
        if !self.files.framed || states.off || self.session.is_rebuilding() {
            return;
        }
        let begun = *states.begun_ns.get_or_insert(now);
        let newest = lock(&states.shared.written_ns).unwrap_or(begun).max(begun);
        let age = now.saturating_sub(newest);
        let minutes = if age > 2 * FILE_EVERY_NS {
            age / MINUTE_NS
        } else {
            0
        };
        if minutes != states.told {
            let notice = LogInput::HostNotice {
                class: CLASS_STATE_OLD,
                value: minutes,
            };
            let _ = self.apply_input(runtime, &notice, false);
            self.files.states.told = minutes;
        }
    }

    /// Behind the first frame: a session with a part that no state holds says so, once, with the
    /// part's name, and writes none.
    pub(super) fn look_for_state(&mut self, runtime: &RegionalRuntime) {
        if std::mem::replace(&mut self.files.states.looked, true) {
            return;
        }
        let Some(taken) = self.files.states.claim((0, false), PathBuf::new(), 0) else {
            return;
        };
        if let Err(why) = self.encode_state(runtime, taken).map(drop) {
            self.files.states.off = true;
            eprintln!(
                "no session state is written: this session has {why}; a restart replays its log"
            );
        }
    }

    /// The state of the session as it stands, for file `taken.number`.
    fn encode_state(
        &mut self,
        runtime: &RegionalRuntime,
        mut taken: Taken,
    ) -> Result<Taken, String> {
        self.beside.behind_shown = self.session.behind_shown;
        self.beside.quarantine = self.session.side.quarantine_chain;
        let at = Position {
            file: u64::from(taken.number),
            next_sequence: self.session.log().records(),
            tail: self.session.log().tail(),
            offset: taken.offset,
        };
        let buffer = std::mem::take(&mut taken.bytes);
        taken.bytes = encode_into(runtime, &self.beside, at, buffer)?;
        Ok(taken)
    }

    /// At the record that a followed log goes on: the state of the file that begins there, for the
    /// engine that may serve from this folder (OA-REG-156). None while what came of the file before
    /// is not known: the number of this one follows from that one's.
    pub(super) fn followed_state(&mut self, runtime: &mut RegionalRuntime) -> Option<Going> {
        if !self.files.framed {
            return None;
        }
        self.look_for_state(runtime);
        if self.files.asked && !self.files.states.off {
            self.files.states.skipped += 1;
            self.files.states.unsaid += 1;
            return None;
        }
        self.take_state(runtime, self.files.number.saturating_add(1))
    }

    /// Says how many states a followed log went without, at the end of its catching up.
    pub(crate) fn say_skipped(&mut self) {
        let unsaid = std::mem::take(&mut self.files.states.unsaid);
        if unsaid > 0 {
            eprintln!("{unsaid} session states skipped while catching up");
        }
    }

    /// Behind the record that the log goes on: the state file `number` begins with, to be handed
    /// over when that file is known to be made.
    pub(super) fn take_state(&mut self, runtime: &RegionalRuntime, number: u32) -> Option<Going> {
        if self.files.states.off || self.session.stop().is_some() {
            return None;
        }
        let path = state_path(self.evidence.log.as_deref()?, number);
        let cutoff_ns = self.beside.carried.last_receipt_ns.unwrap_or(0);
        self.files.states.taken_ns = Some(cutoff_ns);
        let Some(taken) = self.files.states.claim((number, false), path, cutoff_ns) else {
            self.files.states.skipped += 1;
            // A log that follows may meet many while it catches up, and says them once.
            if self.session.is_rebuilding() {
                self.files.states.unsaid += 1;
            } else {
                eprintln!(
                    "session state of file {number} skipped, the one before still being written \
                     ({} skipped)",
                    self.files.states.skipped
                );
            }
            return None;
        };
        match self.encode_state(runtime, taken) {
            Ok(taken) => Some(Going(self.files.states.thread()?, taken)),
            Err(why) => {
                self.files
                    .states
                    .shared
                    .failed
                    .fetch_add(1, Ordering::AcqRel);
                eprintln!("session state of file {number} not written: {why}");
                None
            }
        }
    }
}

impl FileLog {
    /// From now on the log takes a state between its files too, as often as
    /// [`crate::input_log_set::states_every`] says, the first at once: a folder with none would have
    /// a restart read its whole file. Called for a log that is served.
    pub(crate) fn states_between_files(&mut self) {
        self.files.states.every_ns = states_every_ns();
        self.files.states.follows = false;
    }

    /// The same for a log that follows another, so that it has some when it comes to serve
    /// (OA-REG-156).
    pub(crate) fn states_while_following(&mut self) {
        self.files.states.every_ns = states_every_ns();
        self.files.states.follows = true;
    }

    /// The log begins from a state inside a file, whose records it holds as the old log did: the
    /// state is at the same place in this one, and is kept as the oldest of its own, so that a restart
    /// soon after finds one with enough behind it (OA-REG-156).
    pub(super) fn keep_brought(&mut self, path: PathBuf, bytes: Vec<u8>) {
        if states_every_ns() == 0 {
            return;
        }
        if let Some(thread) = self.files.states.thread() {
            // A thread that has ended takes nothing, and a restart reads from the file's start.
            let _ = thread.send(Job::Keep(path, bytes));
        }
    }

    /// Behind a cutoff applied from another log, whose frame goes to nobody.
    pub(crate) fn state_followed(&mut self, runtime: &RegionalRuntime, input: &LogInput) {
        if self.files.states.follows && second_of(input).is_some() {
            self.state_between(runtime);
        }
    }

    /// Behind a frame with no file due: the state between files that is due, encoded here and handed
    /// to the writer, which hands it on behind the evidence of the records before it.
    pub(super) fn state_between(&mut self, runtime: &RegionalRuntime) {
        let Some(now) = self.beside.carried.last_receipt_ns else {
            return;
        };
        let states = &self.files.states;
        let since = states.taken_ns.filter(|_| states.between_taken);
        let due = states.every_ns > 0
            && since.is_none_or(|since| now.saturating_sub(since) >= states.every_ns);
        // Not while the file's number is not known, or a line of its evidence is still to be taken.
        if !due || states.off || self.files.asked || self.pending_len > 0 {
            return;
        }
        let rebuilding = self.session.is_rebuilding() && !states.follows;
        if self.session.stop().is_some() || rebuilding {
            return;
        }
        let number = self.files.number;
        let (Some(log), records) = (self.evidence.log.as_deref(), self.session.log().records())
        else {
            return;
        };
        let path = between_path(&numbered(log, number), records);
        self.files.states.taken_ns = Some(now);
        self.files.states.between_taken = true;
        let Some(mut taken) = self.files.states.claim((number, true), path, now) else {
            self.files.states.skipped += 1;
            eprintln!(
                "session state skipped, the one before still being written ({} skipped)",
                self.files.states.skipped
            );
            return;
        };
        taken.offset = self.session.fill().2;
        match self.encode_state(runtime, taken) {
            Ok(taken) => self.hand_behind_evidence(taken),
            Err(why) => {
                self.files
                    .states
                    .shared
                    .failed
                    .fetch_add(1, Ordering::AcqRel);
                eprintln!("session state between files not written: {why}");
            }
        }
    }

    /// Has the writer flush the evidence and hand `taken` to the states' thread with the file it is
    /// in. The writer waits for no disk in this.
    fn hand_behind_evidence(&mut self, mut taken: Taken) {
        let Some(thread) = self.files.states.thread() else {
            return;
        };
        let file = Arc::clone(&self.evidence.file);
        let abandoned = self.session.writer_abandoned();
        let job = Box::new(move || {
            let Some(mut out) = lock_unless_held(&file, abandoned) else {
                return Ok(());
            };
            out.flush()?;
            if let EvidenceSink::Plain(held, _) = out.get_ref() {
                if let Ok(held) = held.try_clone() {
                    taken.evidence = Some(held);
                    // A thread that has ended takes nothing, and the buffer comes back.
                    let _ = thread.send(Job::Write(taken));
                }
            }
            Ok(())
        });
        if let Err(error) = self.session.write_behind(job, 0) {
            self.session
                .stop_logging(format!("evidence write failed: {error}"));
        }
    }
}

#[cfg(test)]
impl FileLog {
    /// Takes a state between files each `seconds` of the session.
    pub(crate) fn states_each_for_test(&mut self, seconds: i64) {
        self.files.states.every_ns = seconds * 1_000_000_000;
    }

    /// The states between files that could not be removed.
    pub(crate) fn unremoved_for_test(&self) -> u64 {
        self.files.states.shared.unremoved.load(Ordering::Acquire)
    }

    /// What a state of this session holds beside its runtime, kept as the records are written.
    pub(crate) fn beside(&self) -> &crate::runtime::state::session::Beside {
        &self.beside
    }

    /// Why the next file has not begun.
    pub(crate) fn why_no_file_for_test(&self) -> String {
        format!(
            "asked {}, due {:?}, stop {:?}, records and bytes {:?}, writer: {}",
            self.files.asked,
            self.files.due,
            self.session.stop(),
            self.session.fill(),
            self.session.writer_now()
        )
    }

    /// The seconds of the session not yet on disk.
    pub(crate) fn behind_s_for_test(&self) -> u64 {
        self.session.behind_s()
    }

    /// Whether no state is being written, and the states skipped and failed.
    pub(crate) fn states_for_test(&self) -> (bool, u64, u64) {
        let states = &self.files.states;
        let busy = |between| states.shared.slot(between).1.load(Ordering::Acquire);
        let idle = !busy(false) && !busy(true);
        let failed = states.shared.failed.load(Ordering::Acquire);
        (idle, states.skipped, failed)
    }

    /// The disk has room for `bytes` of each state.
    pub(crate) fn state_room_for_test(&self, bytes: usize) {
        self.files
            .states
            .shared
            .room
            .store(bytes, Ordering::Release);
    }
}

#[cfg(test)]
#[path = "input_log_state_file_tests.rs"]
mod tests;
