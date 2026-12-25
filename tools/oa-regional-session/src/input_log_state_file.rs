//! The state a new file of a log begins with (OA-REG-156): `<log>.000007.state` is the session just
//! before the first record of file 7. The session encodes it when that cutoff's frame has left and a
//! thread of its own hashes and writes it, which never holds the session, the log's writer or its
//! queue. Nothing of it goes into the log, and the log stays the record. Shell (B1, B3, B7).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use super::{lock, FileLog, FILE_EVERY_NS};
use crate::host_faults::CLASS_STATE_OLD;
use crate::input_log::{second_of, LogInput};
use crate::input_log_file::create_new;
use crate::input_log_set::numbered;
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
    /// The receipt time of the cutoff of the newest state written.
    written_ns: Mutex<Option<i64>>,
    failed: AtomicU64,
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
    shared: Arc<Shared>,
}

impl Drop for Taken {
    fn drop(&mut self) {
        *lock(&self.shared.buffer) = std::mem::take(&mut self.bytes);
        self.shared.busy.store(false, Ordering::Release);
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
    /// The receipt time of the first cutoff of this session.
    begun_ns: Option<i64>,
    /// The minutes the strip says the newest state is old, 0 for no such line.
    told: i64,
    skipped: u64,
    /// Those of them a followed log had no state for, not yet said.
    unsaid: u64,
}

impl States {
    /// The buffer, unless the last state is still being written.
    fn claim(&mut self, number: u32, path: PathBuf, cutoff_ns: i64) -> Option<Taken> {
        if self.shared.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(Taken {
            bytes: std::mem::take(&mut *lock(&self.shared.buffer)),
            number,
            path,
            cutoff_ns,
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
}

impl Job {
    fn done(self, shared: &Shared) {
        match self {
            Self::Write(taken) => write(taken),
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
/// stream; the next file has its own state.
fn write(mut taken: Taken) {
    taken.bytes = seal(std::mem::take(&mut taken.bytes));
    match put(&taken.path, &taken.bytes, &taken.shared) {
        Ok(()) => *lock(&taken.shared.written_ns) = Some(taken.cutoff_ns),
        Err(why) => {
            taken.shared.failed.fetch_add(1, Ordering::AcqRel);
            eprintln!(
                "session state {} not written: {why}; REPORT TO TECHNICIAN",
                taken.path.display()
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
        let Some(taken) = self.files.states.claim(0, PathBuf::new(), 0) else {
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
        let Some(taken) = self.files.states.claim(number, path, cutoff_ns) else {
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

#[cfg(test)]
impl FileLog {
    /// What a state of this session holds beside its runtime, kept as the records are written.
    pub(crate) fn beside(&self) -> &crate::runtime::state::session::Beside {
        &self.beside
    }

    /// Whether no state is being written, and the states skipped and failed.
    pub(crate) fn states_for_test(&self) -> (bool, u64, u64) {
        let states = &self.files.states;
        let idle = !states.shared.busy.load(Ordering::Acquire);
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
