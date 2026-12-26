//! The keeper (shell): writes into a folder of its own what a sender sends it. It marks the folder's log
//! as a copy before it takes the log's lock, and marks the engine gone only when the sender has said so,
//! after every byte before that is on the disk (the session's `log_lock` reads both marks). A sync that
//! fails ends it: Linux says of a write-back that failed once and drops the pages, so the next sync would
//! succeed and the bytes not be there.

use crate::names::{self, names_in, Name};
use crate::wire::{Bad, Life, Message, CHUNK, MOST_STATE, MOST_WHOLE};
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How often the keeper says what it has of the log, when it is not asked.
const PAIR_EVERY: Duration = Duration::from_millis(250);
/// A sender says something at least once a second; one that is silent this long is taken for gone, so
/// that the next can connect.
const SILENT: Duration = Duration::from_secs(5);
/// The end of the name of a file while it is written.
const PART: &str = ".link.part";
const WHOLE: &str = "the copy is whole: its engine is gone, and nothing more of it is taken";

/// Puts a file or a folder on the disk. A test gives one that fails.
type ToDisk = fn(&File) -> io::Result<()>;

/// A file of the copy that grows.
struct Growing {
    name: Name,
    file: Arc<File>,
    length: u64,
    /// How much of it is on the disk.
    synced: u64,
}

/// What the thread that syncs and answers shares with the one that writes.
#[derive(Default)]
struct Files {
    growing: BTreeMap<String, Growing>,
    /// A file has its name since the folder was last synced.
    named: bool,
    /// Why nothing more is taken: a sync has failed.
    lost: Option<String>,
    /// The bytes of the log that the sender had in its own files before the first of the copy, which
    /// count as had and on disk once the copy has a file of the log.
    before: u64,
}

fn lock(files: &Mutex<Files>) -> MutexGuard<'_, Files> {
    files.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a sync gave. The first that fails is kept, and ends the keeper.
fn on_disk(files: &Mutex<Files>, synced: io::Result<()>) -> Result<(), String> {
    synced.map_err(|e| {
        let why = format!("the copy is not on the disk, and nothing more is taken: {e}");
        lock(files).lost.get_or_insert(why).clone()
    })
}

/// A file made whole, while its bytes come.
struct Part {
    name: String,
    file: File,
    written: u64,
}

/// Why a connection ends.
struct End {
    again: bool,
    why: String,
}

impl End {
    fn no(why: impl Into<String>) -> Self {
        Self {
            again: false,
            why: why.into(),
        }
    }

    fn disk(e: io::Error) -> Self {
        Self {
            again: true,
            why: format!("the copy cannot be written: {e}"),
        }
    }
}

/// The copy in its folder. There is one, and it outlives each connection.
struct Kept {
    dir: PathBuf,
    /// The name of its log, once a sender has said it or when the folder already holds one.
    log: Option<String>,
    /// The lock of that log, until the sender says that the engine is gone. A copy marked whole
    /// is never locked or changed again.
    held: Option<File>,
    /// The number of the first file of the log the copy gets.
    first: u32,
    /// A sender came with another life of the log: the keeper takes nothing more.
    other_life: bool,
    files: Arc<Mutex<Files>>,
    sync: ToDisk,
}

impl Kept {
    fn open(dir: &Path, sync: ToDisk) -> Result<Self, String> {
        let at = |e: io::Error| format!("{}: {e}", dir.display());
        oa_sealed::refuse(dir)?;
        match DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(at(e)),
            _ => {}
        }
        let mut kept = Self {
            dir: dir.to_owned(),
            log: None,
            held: None,
            first: 0,
            other_life: false,
            files: Arc::default(),
            sync,
        };
        // A copy that begins at a later file has no file under the log's own name: its mark says it.
        let mut logs: Vec<String> = (names_in(dir).map_err(at)?.iter())
            .map(|name| name.strip_suffix(names::COPY).unwrap_or(name))
            .filter(|name| names::is_log(name))
            .map(str::to_owned)
            .collect();
        logs.sort_unstable();
        logs.dedup();
        match logs.as_slice() {
            [] => {}
            [log] if kept.beside(log, names::GONE).exists() => kept.log = Some(log.clone()),
            // Held before anything else is done: a standby may be following the copy already.
            [log] => kept.begin(log).map_err(|end| end.why)?,
            _ => return Err(format!("{}: more than one log", dir.display())),
        }
        Ok(kept)
    }

    fn beside(&self, log: &str, end: &str) -> PathBuf {
        self.dir.join(format!("{log}{end}"))
    }

    /// Makes the empty mark `<log><end>`, whole and on the disk.
    fn mark(&self, log: &str, end: &str) -> Result<(), End> {
        self.mark_with(log, end, "")
    }

    /// As `mark`, with `text` in it.
    fn mark_with(&self, log: &str, end: &str, text: &str) -> Result<(), End> {
        let path = self.beside(log, end);
        oa_sealed::refuse(&path).map_err(End::no)?;
        let mut file = File::create(part_of(&path)).map_err(End::disk)?;
        file.write_all(text.as_bytes()).map_err(End::disk)?;
        self.sync(&file)?;
        self.place(&path)
    }

    /// Whether the copy still takes anything.
    fn sound(&self) -> Result<(), End> {
        lock(&self.files)
            .lost
            .as_ref()
            .map_or(Ok(()), |why| Err(End::no(why.clone())))
    }

    /// As `sound`, and whether the copy's log is still this keeper's: once it has said that the engine
    /// is gone, a standby may write beside it.
    fn takes(&self) -> Result<(), End> {
        self.sound()?;
        match self.held {
            Some(_) => Ok(()),
            None => Err(End::no(WHOLE)),
        }
    }

    fn sync(&self, file: &File) -> Result<(), End> {
        self.sound()?;
        on_disk(&self.files, (self.sync)(file)).map_err(End::no)
    }

    /// The folder `folder`, and so the names in it.
    fn sync_names(&self, folder: &Path) -> Result<(), End> {
        self.sound()?;
        let synced = oa_sealed::open(folder).and_then(|folder| (self.sync)(&folder));
        on_disk(&self.files, synced).map_err(End::no)
    }

    /// Gives the file written whole beside `path` its name, and puts the name on the disk.
    fn place(&self, path: &Path) -> Result<(), End> {
        fs::rename(part_of(path), path).map_err(End::disk)?;
        self.sync_names(path.parent().unwrap_or(&self.dir))
    }

    /// Takes the log of this name: its lock, and what the folder holds of it already.
    fn begin(&mut self, log: &str) -> Result<(), End> {
        let path = self.beside(log, names::LOCK);
        oa_sealed::refuse(&path).map_err(End::no)?;
        if !self.beside(log, names::COPY).exists() {
            // A live session's folder, or another's: a mark in it would keep its standby from it.
            if path.exists() || self.dir.join(log).exists() {
                return Err(End::no("the folder holds a log that is not a copy"));
            }
            self.mark(log, names::COPY)?;
        }
        let held = File::create(&path).map_err(End::disk)?;
        held.try_lock().map_err(|_| {
            End::no("another program holds the lock of the copy: a standby has gone on from it")
        })?;
        let mark = oa_sealed::read(self.beside(log, names::COPY))
            .map_err(|e| End::no(format!("the mark of the copy: {e}")))?;
        let mark =
            String::from_utf8(mark).map_err(|_| End::no("the mark of the copy cannot be read"))?;
        let said: Vec<&str> = mark.split_whitespace().collect();
        let (first, before) = match said.as_slice() {
            [] => (0, 0),
            [first, before] => first
                .parse()
                .ok()
                .zip(before.parse().ok())
                .ok_or_else(|| End::no("the mark of the copy cannot be read"))?,
            _ => return Err(End::no("the mark of the copy cannot be read")),
        };
        self.first = first;
        let mut files = lock(&self.files);
        files.before = before;
        for wire in names_in(&self.dir).map_err(End::disk)? {
            let Some(name) = Name::of(log, &wire).filter(|name| name.grows()) else {
                continue;
            };
            let path = self.dir.join(&wire);
            oa_sealed::refuse(&path).map_err(End::no)?;
            // seal-allow: a file of the copy, refused above, opened to write at its end
            let file = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(End::disk)?;
            let length = file.metadata().map_err(End::disk)?.len();
            let growing = Growing {
                name,
                file: Arc::new(file),
                length,
                synced: 0,
            };
            files.growing.insert(wire, growing);
        }
        drop(files);
        self.held = Some(held);
        self.log = Some(log.to_owned());
        Ok(())
    }

    /// Whether the copy has a file of the log.
    fn has_log(&self) -> bool {
        has_log(&lock(&self.files))
    }

    /// The sender says where the copy begins, before it sends a file of the log: kept with the mark of
    /// the copy, so that a keeper started again counts as this one.
    fn begin_at(&mut self, first: u32, before: u64) -> Result<(), End> {
        self.takes()?;
        if self.has_log() {
            return Err(End::no("the copy has begun its log already"));
        }
        let log = self.log.clone().unwrap_or_default();
        self.mark_with(&log, names::COPY, &format!("{first}\t{before}\n"))?;
        self.first = first;
        lock(&self.files).before = before;
        Ok(())
    }

    /// Whether the copy has anything that is of one life of its log: a file that grows, or a state. The chains
    /// and a state come before the first file of the log.
    fn of_a_life(&self, log: &str) -> Result<bool, End> {
        let state = |wire: &String| matches!(Name::of(log, wire), Some(Name::State(_)));
        let names = names_in(&self.dir).map_err(End::disk)?;
        Ok(!lock(&self.files).growing.is_empty() || names.iter().any(state))
    }

    /// A copy that has anything of one life of its log is of that life: the files of another are never joined
    /// to it, however alike they are.
    fn same_life(&mut self, log: &str, life: Life) -> Result<(), End> {
        let said: String = life.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = self.beside(log, names::LIFE);
        if !self.of_a_life(log)? {
            return self.mark_with(log, names::LIFE, &said);
        }
        let held = oa_sealed::read(path).map_err(End::disk)?;
        if held != said.as_bytes() {
            self.other_life = true;
            return Err(End::no("the copy is of another life of this log"));
        }
        Ok(())
    }

    /// Answers a sender's first message with what the copy has.
    fn hello(&mut self, log: &str, life: Life, to: &mut UnixStream) -> Result<(), End> {
        if !names::is_log(log) {
            return Err(End::no(format!("{log:?} is not the name of a log")));
        }
        match &self.log {
            None => self.begin(log)?,
            Some(mine) if mine != log => {
                return Err(End::no(format!(
                    "the copy is of {mine}, and this sender has {log}"
                )))
            }
            Some(_) => {}
        }
        self.same_life(log, life)?;
        if self.beside(log, names::GONE).exists() {
            return Err(End::no(WHOLE));
        }
        self.sound()?;
        let mut have = Vec::new();
        for (name, growing) in &lock(&self.files).growing {
            let tail = tail_of(&self.dir.join(name), growing.length).map_err(End::disk)?;
            have.push((name.clone(), growing.length, tail));
        }
        let weather = self.dir.join(format!("{log}{}", names::WEATHER));
        for name in names_in(&weather).unwrap_or_default() {
            if Name::of(log, &name) == Some(Name::Weather) {
                have.push((name, 0, [0; 32]));
            }
        }
        // Its states, so that one is not sent again.
        for name in names_in(&self.dir).map_err(End::disk)? {
            if let Some(Name::State(_)) = Name::of(log, &name) {
                have.push((name, 0, [0; 32]));
            }
        }
        for (name, length, tail) in have {
            let message = Message::Have { name, length, tail };
            message.send(to).map_err(End::disk)?;
        }
        Message::Ready.send(to).map_err(End::disk)
    }

    /// The name on the list that `wire` is, or the refusal of it.
    fn named(&self, wire: &str) -> Result<(Name, PathBuf), End> {
        let log = self.log.as_deref().unwrap_or_default();
        let name = Name::of(log, wire)
            .ok_or_else(|| End::no(format!("{wire:?} is not a file that is sent")))?;
        let path = self.dir.join(name.place(log, wire));
        oa_sealed::refuse(&path).map_err(End::no)?;
        Ok((name, path))
    }

    /// Bytes of a file that grows, at its end. A new file has its name once its first bytes are in it.
    fn data(&mut self, wire: &str, offset: u64, bytes: &[u8]) -> Result<(), End> {
        self.takes()?;
        let (name, path) = self.named(wire)?;
        if !name.grows() {
            return Err(End::no(format!("{wire} is made whole")));
        }
        let mut files = lock(&self.files);
        let held = files.growing.get(wire);
        let (at, held) = held.map_or((0, None), |g| (g.length, Some(Arc::clone(&g.file))));
        // Only a file that is not the log is made with nothing in it.
        let nothing = bytes.is_empty() && (held.is_some() || matches!(name, Name::Log(_)));
        if offset != at || nothing {
            return Err(End::no(format!(
                "{wire}: bytes from {offset}, and the copy has {at}"
            )));
        }
        let length = at.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if let Some(file) = held {
            drop(files);
            file.write_all_at(bytes, at).map_err(End::disk)?;
            if let Some(growing) = lock(&self.files).growing.get_mut(wire) {
                growing.length = length;
            }
            return Ok(());
        }
        if let Some(number) = match name {
            Name::Log(number) if number != self.first => Some(number),
            _ => None,
        } {
            let log = self.log.as_deref().unwrap_or_default();
            let before = number.checked_sub(1).and_then(|n| Name::Log(n).wire(log));
            let before = before.unwrap_or_default();
            if !files.growing.contains_key(&before) {
                return Err(End::no(format!("{wire} before {before}")));
            }
        }
        let part = part_of(&path);
        let mut file = File::create(&part).map_err(End::disk)?;
        file.write_all(bytes).map_err(End::disk)?;
        fs::rename(&part, &path).map_err(End::disk)?;
        let growing = Growing {
            name,
            file: Arc::new(file),
            length,
            synced: 0,
        };
        files.growing.insert(wire.to_owned(), growing);
        files.named = true;
        Ok(())
    }

    /// Bytes of a file made whole, put in place when the last of them is written.
    fn whole(
        &mut self,
        part: &mut Option<Part>,
        wire: &str,
        total: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), End> {
        self.takes()?;
        let (name, path) = self.named(wire)?;
        let most = match name {
            Name::State(_) => MOST_STATE,
            _ => MOST_WHOLE,
        };
        if name == Name::Before && self.has_log() {
            return Err(End::no(format!("{wire} comes before the log")));
        }
        if name.grows() || total > most {
            return Err(End::no(format!(
                "{wire}: a file of {total} bytes is not made whole"
            )));
        }
        if offset == 0 {
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder).map_err(End::disk)?;
            }
            let file = File::create(part_of(&path)).map_err(End::disk)?;
            let name = wire.to_owned();
            *part = Some(Part {
                name,
                file,
                written: 0,
            });
        }
        let after = offset.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let next = |p: &&mut Part| p.name == wire && p.written == offset && after <= total;
        let Some(open) = part.as_mut().filter(next) else {
            return Err(End::no(format!("{wire}: bytes from {offset} out of turn")));
        };
        open.file.write_all(bytes).map_err(End::disk)?;
        open.written = after;
        if after < total {
            return Ok(());
        }
        self.sync(&open.file)?;
        *part = None;
        // A standby of the copy that went on from it has made this name, which is then its own.
        if name == Name::Mark(names::SUCCESSOR) && path.exists() {
            return fs::remove_file(part_of(&path)).map_err(End::disk);
        }
        self.place(&path)
    }

    /// The engine is gone and every byte of it has come: they are put on the disk, the copy is
    /// marked so, and its lock is let go. A standby of the copy waits for the mark and the lock.
    fn gone(&mut self) -> Result<(), End> {
        let log = self.log.clone().unwrap_or_default();
        let growing: Vec<_> = (lock(&self.files).growing.values())
            .map(|g| Arc::clone(&g.file))
            .collect();
        for file in growing {
            self.sync(&file)?;
        }
        // Their names too, before the mark says that all is there.
        self.sync_names(&self.dir)?;
        self.mark(&log, names::GONE)?;
        self.held = None;
        Ok(())
    }
}

fn part_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PART);
    PathBuf::from(name)
}

/// The digest of the last [`CHUNK`] bytes of the first `length` of the file at `path`.
pub(crate) fn tail_of(path: &Path, length: u64) -> io::Result<[u8; 32]> {
    let chunk = u64::try_from(CHUNK).unwrap_or(u64::MAX);
    let from = length.saturating_sub(chunk);
    let size = usize::try_from(length - from).map_err(io::Error::other)?;
    let mut bytes = vec![0; size];
    oa_sealed::open_regular(path)?
        .0
        .read_exact_at(&mut bytes, from)?;
    Ok(oa_sha256::sha256(&bytes))
}

fn has_log(files: &Files) -> bool {
    (files.growing.values()).any(|g| matches!(g.name, Name::Log(_)))
}

/// Syncs what has come, and gives the bytes of the log the copy has and those it has on its disk; why
/// not, once a sync has failed.
fn sync_round(dir: &Path, files: &Mutex<Files>, sync: ToDisk) -> Result<(u64, u64), String> {
    let (mut behind, named) = {
        let mut files = lock(files);
        if let Some(why) = &files.lost {
            return Err(why.clone());
        }
        let behind: Vec<_> = (files.growing.iter())
            .filter(|(_, g)| g.length > g.synced)
            .map(|(wire, g)| (g.name, wire.clone(), Arc::clone(&g.file), g.length))
            .collect();
        (behind, std::mem::take(&mut files.named))
    };
    // The chain before the log that says how far it goes.
    behind.sort_by_key(|(name, ..)| !name.is_chain());
    if named {
        on_disk(files, oa_sealed::open(dir).and_then(|dir| sync(&dir)))?;
    }
    for (_, wire, file, length) in behind {
        on_disk(files, sync(&file))?;
        if let Some(growing) = lock(files).growing.get_mut(&wire) {
            growing.synced = length;
        }
    }
    Ok(of_the_log(&lock(files)))
}

/// The bytes of the log the copy has, and those of them it has on its disk; the sender's own files before
/// the first of the copy count in both once it has a file of the log.
fn of_the_log(files: &Files) -> (u64, u64) {
    let before = if has_log(files) { files.before } else { 0 };
    let (mut received, mut synced) = (before, before);
    for g in files.growing.values() {
        if matches!(g.name, Name::Log(_)) {
            received = received.saturating_add(g.length);
            synced = synced.saturating_add(g.synced);
        }
    }
    (received, synced)
}

/// Says to the sender; whether the connection is still there.
fn tell(to: &Mutex<UnixStream>, message: &Message) -> bool {
    let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
    message.send(&mut *to).is_ok()
}

/// Says the two numbers of [`sync_round`] four times a second and when `asked`, until the connection is
/// gone. When asked it first says what it has, before the disk has it: a frame waits for no more. The
/// asks that have come by then are answered by the one round. A sync that fails is said, and no more of
/// the sender is read.
fn answer(
    dir: &Path,
    files: &Mutex<Files>,
    sync: ToDisk,
    asked: &Receiver<()>,
    to: &Mutex<UnixStream>,
) {
    loop {
        match asked.recv_timeout(PAIR_EVERY) {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) => {
                while asked.try_recv().is_ok() {}
                let (received, synced, lost) = {
                    let files = lock(files);
                    let (received, synced) = of_the_log(&files);
                    (received, synced, files.lost.is_some())
                };
                // With a sync to do; else the round below says the same at once.
                if !lost && received > synced && !tell(to, &Message::Pair { received, synced }) {
                    return;
                }
            }
        }
        let said = sync_round(dir, files, sync);
        let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
        let (message, last) = match said {
            Ok((received, synced)) => (Message::Pair { received, synced }, false),
            Err(why) => (Message::Refused { again: false, why }, true),
        };
        let sent = message.send(&mut *to);
        if last {
            let _ = to.shutdown(Shutdown::Read);
        }
        if last || sent.is_err() {
            return;
        }
    }
}

/// Takes what one sender sends, until the link ends or something is refused.
fn take(kept: &mut Kept, stream: &UnixStream) -> Result<(), End> {
    let link = |bad: Bad| match bad {
        Bad::Link(e) => End {
            again: true,
            why: format!("the link: {e}"),
        },
        other => End::no(other.to_string()),
    };
    let mut reader = stream;
    let mut writer = stream.try_clone().map_err(End::disk)?;
    let Message::Hello(log, life) = Message::read(&mut reader).map_err(link)? else {
        return Err(End::no("a sender says hello first"));
    };
    // A refusal is said to the sender, which would else come again and again.
    kept.hello(&log, life, &mut writer)
        .inspect_err(|end| refuse(&mut writer, end))?;
    let writer = Arc::new(Mutex::new(writer));
    let (ask, asked) = channel();
    let answering = {
        let (dir, files, sync, to) = (
            kept.dir.clone(),
            Arc::clone(&kept.files),
            kept.sync,
            Arc::clone(&writer),
        );
        std::thread::Builder::new()
            .name("answers".into())
            .spawn(move || answer(&dir, &files, sync, &asked, &to))
            .map_err(End::disk)?
    };
    // A state comes in pieces between other files made whole.
    let (mut part, mut state) = (None, None);
    let ended = loop {
        let done = match Message::read(&mut reader) {
            Err(bad) => Err(link(bad)),
            Ok(Message::Data {
                name,
                offset,
                bytes,
            }) => kept.data(&name, offset, &bytes),
            Ok(Message::Whole {
                name,
                total,
                offset,
                bytes,
            }) => {
                let log = kept.log.as_deref().unwrap_or_default();
                let of_state = matches!(Name::of(log, &name), Some(Name::State(_)));
                let part = if of_state { &mut state } else { &mut part };
                let done = kept.whole(part, &name, total, offset, &bytes);
                // A sender that is gone needs no word; the read of its link says so.
                if of_state && done.is_ok() {
                    let _ = tell(&writer, &Message::Took);
                }
                done
            }
            Ok(Message::Begin { first, before }) => kept.begin_at(first, before),
            Ok(Message::Gone) => kept.gone(),
            Ok(Message::Ask) => {
                // The thread ends only with this connection.
                let _ = ask.send(());
                Ok(())
            }
            Ok(_) => Err(End::no("a message that a sender does not send")),
        };
        if done.is_err() {
            break done;
        }
    };
    drop(ask);
    // Its last pair goes before the refusal, so no two writes are in one another.
    let _ = answering.join();
    if let Err(end) = &ended {
        refuse(
            &mut writer.lock().unwrap_or_else(PoisonError::into_inner),
            end,
        );
    }
    ended
}

/// Says why the connection ends.
fn refuse(to: &mut UnixStream, end: &End) {
    let (again, why) = (end.again, end.why.clone());
    // A sender that is gone needs no reason.
    let _ = Message::Refused { again, why }.send(to);
}

/// The socket at `path`, this program's alone: one that another still answers on is left to it.
pub(crate) fn listen(path: &Path) -> Result<UnixListener, String> {
    let at = |e: io::Error| format!("{}: {e}", path.display());
    if UnixStream::connect(path).is_ok() {
        return Err(format!("{}: another program listens here", path.display()));
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(at(e)),
        _ => {}
    }
    let listener = UnixListener::bind(path).map_err(at)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(at)?;
    Ok(listener)
}

/// The number on the disk of the socket at `path`: none when it is gone, and another once somebody else
/// listens there.
pub(crate) fn socket_of(path: &Path) -> Option<u64> {
    // seal-allow: the number of a socket this program made; nothing is read
    fs::symlink_metadata(path).ok().map(|of| of.ino())
}

/// Keeps the copy in `dir` for the sender that connects to `socket`, one at a time, until the program is
/// ended. It returns only when it cannot go on, or when the socket at `socket` is no longer its own.
pub fn keep(dir: &Path, socket: &Path) -> Result<(), String> {
    let kept = Kept::open(dir, File::sync_all)?;
    let listener = listen(socket)?;
    let own = socket_of(socket);
    let (lost, why) = sync_channel(1);
    std::thread::Builder::new()
        .name("accept".into())
        .spawn(move || accept(&listener, kept, &lost))
        .map_err(|e| format!("the thread of the socket: {e}"))?;
    loop {
        match why.recv_timeout(PAIR_EVERY) {
            Err(RecvTimeoutError::Timeout) if socket_of(socket) == own => {}
            Err(RecvTimeoutError::Timeout) => return Err("its socket is no longer its own".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("the socket ended".into()),
            Ok(why) => return Err(why),
        }
    }
}

/// Gives each sender in turn its thread, and says on `lost` that the copy takes nothing more.
fn accept(listener: &UnixListener, kept: Kept, lost: &SyncSender<String>) {
    let kept = Arc::new(Mutex::new(kept));
    let busy = Arc::new(AtomicBool::new(false));
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let timed = stream
            .set_read_timeout(Some(SILENT))
            .and_then(|()| stream.set_write_timeout(Some(SILENT)));
        if timed.is_err() {
            continue;
        }
        if busy.swap(true, Ordering::SeqCst) {
            let why = "a sender is connected already".to_owned();
            let _ = Message::Refused { again: true, why }.send(&mut stream);
            continue;
        }
        let (kept, theirs, lost) = (Arc::clone(&kept), Arc::clone(&busy), lost.clone());
        let spawned = std::thread::Builder::new()
            .name("sender".into())
            .spawn(move || {
                // A thread that ended while it held the copy leaves the keeper taking nothing.
                if let Ok(mut kept) = kept.lock() {
                    if let Err(end) = take(&mut kept, &stream) {
                        eprintln!("oa-log-link: {}", end.why);
                        if kept.other_life {
                            // Its supervisor gives the next keeper a new folder.
                            let _ = lost.try_send(end.why);
                        }
                    }
                    if let Err(end) = kept.sound() {
                        // The channel holds the one reason there can be.
                        let _ = lost.try_send(end.why);
                    }
                }
                theirs.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            busy.store(false, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const LOG: &str = "live.oalog";

    fn copy_in(name: &str, sync: ToDisk) -> (PathBuf, Kept) {
        let dir = std::env::temp_dir().join(format!("oa-keep-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut kept = Kept::open(&dir, sync).unwrap();
        // With a sync that fails the mark of the copy cannot be made, so it is put there.
        File::create(dir.join(format!("{LOG}{}", names::COPY))).unwrap();
        assert!(kept.begin(LOG).is_ok());
        (dir, kept)
    }

    // Derivation: the sync fails once and would work the next time, as after a write-back that failed.
    // The bytes are never said to be on the disk and the copy is never marked whole.
    // REQ: OA-REG-151
    #[test]
    fn after_a_sync_that_failed_nothing_is_said_on_disk_or_marked_whole() {
        let fails: ToDisk = |_| Err(io::Error::other("injected"));
        let (dir, mut kept) = copy_in("sync", fails);
        assert!(kept.data(LOG, 0, b"bytes").is_ok());
        let failed = sync_round(&dir, &kept.files, fails);
        assert!(failed.unwrap_err().contains("injected"));
        assert!(sync_round(&dir, &kept.files, File::sync_all).is_err());
        assert_eq!(lock(&kept.files).growing.get(LOG).unwrap().synced, 0);
        kept.sync = File::sync_all;
        assert!(kept.data(LOG, 5, b"more").is_err());
        assert!(kept.gone().is_err());
        assert!(!dir.join(format!("{LOG}{}", names::GONE)).exists());
        fs::remove_dir_all(&dir).unwrap();

        // The same when the sync that fails is the one the word that the engine is gone asks for.
        let (dir, mut kept) = copy_in("gone", fails);
        assert!(kept.data(LOG, 0, b"bytes").is_ok());
        assert!(kept.gone().is_err() && kept.sound().is_err());
        assert!(!dir.join(format!("{LOG}{}", names::GONE)).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    // Derivation: five asks are there when the thread that answers starts, and the sender is gone. They
    // are one round: what the copy has is said once before the sync and once after it, and no more.
    // REQ: OA-REG-151
    #[test]
    fn asks_that_come_together_are_one_round_and_what_is_had_is_said_before_the_disk_has_it() {
        let (dir, mut kept) = copy_in("asks", File::sync_all);
        assert!(kept.data(LOG, 0, b"bytes").is_ok());
        let (to, mut heard) = UnixStream::pair().unwrap();
        let (ask, asked) = channel();
        (0..5).for_each(|_| ask.send(()).unwrap());
        drop(ask);
        answer(&dir, &kept.files, File::sync_all, &asked, &Mutex::new(to));
        for synced in [0, 5] {
            let pair = Message::Pair {
                received: 5,
                synced,
            };
            assert_eq!(Message::read(&mut heard).unwrap(), pair);
        }
        assert!(Message::read(&mut heard).is_err(), "a second round");
        fs::remove_dir_all(&dir).unwrap();
    }

    // Derivation: a mark whose two numbers cannot be read says nothing of where the copy begins; taken as 0,0
    // the keeper would count too few bytes of a copy begun at a state. The copy is left as it is.
    // REQ: OA-REG-151
    #[test]
    fn a_mark_of_the_copy_that_cannot_be_read_is_refused() {
        for mark in ["2\tmany\n", "2\n", "1 2 3\n"] {
            let dir = std::env::temp_dir().join(format!("oa-keep-{}-mark", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let mut kept = Kept::open(&dir, File::sync_all).unwrap();
            fs::write(dir.join(format!("{LOG}{}", names::COPY)), mark).unwrap();
            let refused = kept.begin(LOG).unwrap_err().why;
            assert!(refused.contains("cannot be read"), "{mark:?}: {refused}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    // Derivation: once the copy is marked whole a standby may go on from it and write its chain there.
    // REQ: OA-REG-151
    #[test]
    fn after_the_engine_is_gone_no_byte_is_written() {
        let (dir, mut kept) = copy_in("after", File::sync_all);
        assert!(kept.data(names::CHAIN, 0, b"row").is_ok());
        assert!(kept.gone().is_ok());
        assert!(kept.data(names::CHAIN, 3, b"x").is_err());
        let mark = format!("{LOG}.stopped");
        assert!(kept.whole(&mut None, &mark, 0, 0, b"").is_err());
        assert_eq!(fs::read(dir.join(names::CHAIN)).unwrap(), b"row");
        assert!(!dir.join(mark).exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
