//! The sender (shell): reads the files of a live session as they grow and sends them to the keeper,
//! each byte as soon as it is read. The order is what a standby of the copy relies on:
//!
//! - an end mark goes only after every byte that was in the growing files when it was seen;
//! - a numbered file of the log, its header, goes before the bytes of the file before it that hold the
//!   record that the log goes on, since a reader looks once for the file when it meets that record; its
//!   own records go after all bytes of the file before it;
//! - a weather file goes before the bytes of the log that name it, and the audit chain before the log;
//! - that the engine is gone goes after all of these.

use crate::keep::{listen, socket_of, tail_of};
use crate::names::{self, names_in, Name};
use crate::wire::{Life, Message, CHUNK, MOST_WHOLE};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// How long the sender sleeps when it has sent all there is.
const POLL: Duration = Duration::from_millis(2);
/// How often it asks when nothing else makes it: also how the keeper knows that it is there.
const ASK_EVERY: Duration = Duration::from_secs(1);
/// A keeper says something four times a second; a link silent this long is made anew.
const SILENT: Duration = Duration::from_secs(5);
/// How long after a link ended the next is tried.
const AGAIN: Duration = Duration::from_millis(100);
/// Whoever waits for the pair at once. One more takes the place of the oldest.
const LISTENERS: usize = 4;
/// Names that are said to be not sent; more are not said.
const SAID_MOST: usize = 256;

#[path = "send_state.rs"]
mod state;
use state::{Ahead, Begun, Going};

/// How the bytes are sent. A test sends small messages, or slowly.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The most bytes of a file in one message, at least a numbered file's header.
    pub chunk: usize,
    /// How long it waits after each message of a file.
    pub pause: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            chunk: CHUNK,
            pause: Duration::ZERO,
        }
    }
}

/// Why a connection ends.
enum End {
    /// The link, or a file for now: it is tried again.
    Again(String),
    /// Nothing is sent from this folder to this keeper.
    Never(String),
    /// The caller has ended it.
    Stopped,
}

fn link(e: io::Error) -> End {
    End::Again(format!("the link: {e}"))
}

/// What the keeper says of the log, for whoever waits on it: a small file replaced by a rename, and a
/// socket (tools/oa-log-link/README.md).
struct Said {
    file: PathBuf,
    /// Its socket for those who listen, and that socket's number on the disk.
    own: (PathBuf, Option<u64>),
    listener: UnixListener,
    listeners: Vec<UnixStream>,
    pair: Option<[u8; 16]>,
}

impl Said {
    fn open(socket: &Path) -> Result<Self, String> {
        let beside = |end: &str| {
            let mut name = socket.as_os_str().to_owned();
            name.push(end);
            PathBuf::from(name)
        };
        let answers = beside(".answers");
        let listener = listen(&answers)?;
        let number = socket_of(&answers);
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let file = beside(".pair");
        match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        Ok(Self {
            file,
            own: (answers, number),
            listener,
            listeners: Vec::new(),
            pair: None,
        })
    }

    /// An error once another program has its socket, or nobody: whoever ran it has gone on without it.
    fn still_own(&self) -> Result<(), End> {
        let (path, number) = &self.own;
        (socket_of(path) == *number)
            .then_some(())
            .ok_or_else(|| End::Never("its socket is no longer its own".into()))
    }

    /// Each word of the keeper goes to whoever waits, so that one who hears none knows that the keeper or the
    /// link is silent; the file changes only when the numbers do.
    fn put(&mut self, received: u64, synced: u64) {
        let mut pair = [0; 16];
        let (low, high) = pair.split_at_mut(8);
        low.copy_from_slice(&received.to_le_bytes());
        high.copy_from_slice(&synced.to_le_bytes());
        self.listeners.retain_mut(|to| to.write_all(&pair).is_ok());
        if self.pair == Some(pair) {
            return;
        }
        self.pair = Some(pair);
        let mut part = self.file.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        let written = File::create(&part)
            .and_then(|mut file| file.write_all(&pair))
            .and_then(|()| fs::rename(&part, &self.file));
        if let Err(e) = written {
            eprintln!("oa-log-link: {}: {e}", self.file.display());
        }
    }

    /// Takes new listeners, and whether one of them has asked.
    fn asked(&mut self) -> bool {
        while let Ok((mut to, _)) = self.listener.accept() {
            let ready = to.set_nonblocking(true).is_ok()
                && self.pair.is_none_or(|pair| to.write_all(&pair).is_ok());
            if ready {
                if self.listeners.len() == LISTENERS {
                    self.listeners.remove(0);
                }
                self.listeners.push(to);
            }
        }
        let mut asked = false;
        self.listeners.retain_mut(|from| {
            let mut bytes = [0; 64];
            match from.read(&mut bytes) {
                Ok(0) => false,
                Ok(_) => {
                    asked = true;
                    true
                }
                Err(e) => e.kind() == io::ErrorKind::WouldBlock,
            }
        });
        asked
    }
}

/// What one connection has sent.
struct Session<'a> {
    folder: &'a Path,
    log: &'a str,
    options: Options,
    link: UnixStream,
    /// Each growing file the keeper has or has been sent, with how much.
    sent: BTreeMap<String, u64>,
    open: BTreeMap<String, File>,
    weather: BTreeSet<String>,
    marks: BTreeMap<String, Vec<u8>>,
    told_gone: bool,
    first: bool,
    /// Bytes of the log or the chain have gone since the keeper was last asked.
    grew: bool,
    /// Where the copy begins.
    begun: Begun,
    /// The state on the way, and the number of the newest the copy has.
    state: Option<Going>,
    state_sent: u32,
    /// The pieces of a state that are in the link.
    ahead: Ahead,
    /// It has been said that the copy cannot begin yet.
    waiting_said: bool,
}

/// The files that grow, with their lengths when looked at, in the order they are sent in.
struct Snapshot {
    chains: Vec<(String, u64)>,
    logs: Vec<(String, u64)>,
    evidence: Vec<(String, u64)>,
}

impl Session<'_> {
    fn say(&mut self, message: &Message) -> Result<(), End> {
        message.send(&mut self.link).map_err(link)?;
        if !self.options.pause.is_zero() {
            std::thread::sleep(self.options.pause);
        }
        Ok(())
    }

    /// The length of the file `wire`, opened once; `None` when it is not there.
    fn length(&mut self, wire: &str) -> Result<Option<u64>, End> {
        let failed = |e: io::Error| End::Again(format!("{wire}: {e}"));
        if !self.open.contains_key(wire) {
            match oa_sealed::open_regular(&self.folder.join(wire)) {
                Ok((file, _)) => {
                    self.open.insert(wire.to_owned(), file);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(failed(e)),
            }
        }
        let file = self.open.get(wire);
        let length = file.map(|file| file.metadata().map(|m| m.len()));
        length.transpose().map_err(failed)
    }

    fn snapshot(&mut self, first: u32) -> Result<Snapshot, End> {
        let mut logs = Vec::new();
        // Each file before the next is looked for: a record that the log goes on, within the length
        // seen, was written after the next file had its number.
        for number in first.. {
            let wire = Name::Log(number).wire(self.log).unwrap_or_default();
            let Some(length) = self.length(&wire)? else {
                break;
            };
            logs.push((wire, length));
        }
        // The chains after the log: what the log says of one was on it before.
        let chains = self.chains()?;
        let mut evidence = Vec::new();
        for number in 0..logs.len() {
            let number = u32::try_from(number).map_or(u32::MAX, |n| first.saturating_add(n));
            let wire = Name::Evidence(number).wire(self.log).unwrap_or_default();
            if let Some(length) = self.length(&wire)? {
                evidence.push((wire, length));
            }
        }
        Ok(Snapshot {
            chains,
            logs,
            evidence,
        })
    }

    /// The audit chains that are there, with their lengths.
    fn chains(&mut self) -> Result<Vec<(String, u64)>, End> {
        let mut chains = Vec::new();
        for wire in [names::CHAIN, names::QUARANTINE] {
            if let Some(length) = self.length(wire)? {
                chains.push((wire.to_owned(), length));
            }
        }
        Ok(chains)
    }

    /// Sends the file `wire` to `length`, from what the keeper has of it.
    fn grow(&mut self, wire: &str, length: u64) -> Result<(), End> {
        let mut at = self.sent.get(wire).copied().unwrap_or(0);
        if length < at {
            return Err(End::Never(format!("{wire}: shorter than the copy")));
        }
        while at < length {
            let most = u64::try_from(self.options.chunk).unwrap_or(u64::MAX);
            let size = usize::try_from(most.min(length - at)).unwrap_or(0);
            let mut bytes = vec![0; size];
            if let Some(file) = self.open.get(wire) {
                file.read_exact_at(&mut bytes, at)
                    .map_err(|e| End::Again(format!("{wire}: {e}")))?;
            }
            self.say(&Message::Data {
                name: wire.to_owned(),
                offset: at,
                bytes,
            })?;
            at = at.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
            self.sent.insert(wire.to_owned(), at);
            let name = Name::of(self.log, wire);
            self.grew |= name.is_some_and(|n| matches!(n, Name::Log(_)) || n.is_chain());
        }
        Ok(())
    }

    fn whole(&mut self, wire: &str, bytes: &[u8]) -> Result<(), End> {
        let total = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let mut offset = 0;
        let mut chunks = bytes.chunks(self.options.chunk.max(1));
        loop {
            // An empty file is one message with no bytes.
            let chunk = chunks.next().unwrap_or_default();
            self.say(&Message::Whole {
                name: wire.to_owned(),
                total,
                offset,
                bytes: chunk.to_vec(),
            })?;
            offset = offset.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
            if offset >= total {
                return Ok(());
            }
        }
    }

    /// The weather files the keeper has not got.
    fn weather(&mut self) -> Result<(), End> {
        let dir = self.folder.join(format!("{}{}", self.log, names::WEATHER));
        for wire in names_in(&dir).unwrap_or_default() {
            if self.weather.contains(&wire) || Name::of(self.log, &wire) != Some(Name::Weather) {
                continue;
            }
            // One that the session has removed since it was listed is no longer to be had.
            if let Some(bytes) = read_whole(&dir.join(&wire))? {
                self.whole(&wire, &bytes)?;
                self.weather.insert(wire);
            }
        }
        Ok(())
    }

    /// The end marks that are there now, with their bytes.
    fn seen_marks(&self) -> Result<Vec<(String, Vec<u8>)>, End> {
        let mut seen = Vec::new();
        for mark in names::MARKS {
            let wire = format!("{}{mark}", self.log);
            if let Some(bytes) = read_whole(&self.folder.join(&wire))? {
                seen.push((wire, bytes));
            }
        }
        Ok(seen)
    }

    /// Sends all there is now, and of a state one piece after it. Whether to go on at once.
    fn round(&mut self) -> Result<bool, End> {
        let Begun::From(first) = self.begun else {
            // What the first file of the log stands on goes before it.
            self.weather()?;
            for (wire, length) in self.chains()? {
                self.grow(&wire, length)?;
            }
            return self.begin_copy();
        };
        // Both before the lengths, so that each comes after every byte written before it.
        let gone = engine_gone(&self.folder.join(format!("{}{}", self.log, names::LOCK)));
        let marks = self.seen_marks()?;
        let now = self.snapshot(first)?;
        let grew = |(wire, length): &(String, u64)| self.sent.get(wire) != Some(length);
        if std::mem::take(&mut self.first) || now.logs.iter().any(grew) {
            self.weather()?;
        }
        for (wire, length) in &now.chains {
            self.grow(wire, *length)?;
        }
        // Each file of the log gets its start, in the order of their numbers, before any gets the rest.
        for (wire, length) in &now.logs {
            if !self.sent.contains_key(wire) {
                self.grow(wire, (*length).min(names::HEADER_BYTES))?;
            }
        }
        for (wire, length) in &now.logs {
            self.grow(wire, *length)?;
        }
        for (wire, length) in now.chains.iter().chain(&now.evidence) {
            // One that is there and empty is made empty.
            if *length == 0 && !self.sent.contains_key(wire) {
                self.say(&Message::Data {
                    name: wire.clone(),
                    offset: 0,
                    bytes: Vec::new(),
                })?;
                self.sent.insert(wire.clone(), 0);
            }
        }
        for (wire, length) in &now.evidence {
            self.grow(wire, *length)?;
        }
        for (wire, bytes) in marks.into_iter().rev() {
            if self.marks.get(&wire) != Some(&bytes) {
                self.whole(&wire, &bytes)?;
                self.marks.insert(wire, bytes);
            }
        }
        if gone && !self.told_gone {
            self.say(&Message::Gone)?;
            self.told_gone = true;
        }
        // A copy marked whole takes nothing more.
        if self.told_gone {
            return Ok(false);
        }
        self.later_state(first, now.logs.len())
    }

    /// What the keeper has, checked against the files here. Nothing is sent before all of it agrees.
    fn have(&mut self) -> Result<(), End> {
        loop {
            match Message::read(&mut self.link).map_err(|bad| End::Again(bad.to_string()))? {
                Message::Ready => return Ok(()),
                Message::Refused { again, why } => return Err(refused(again, why)),
                Message::Have { name, length, tail } => match Name::of(self.log, &name) {
                    Some(Name::State(number)) => self.state_sent = self.state_sent.max(number),
                    Some(Name::Weather) => {
                        self.weather.insert(name);
                    }
                    Some(file) if file.grows() => {
                        let other = || {
                            End::Never(format!(
                                "{name}: the copy is not of this file; nothing of it is changed"
                            ))
                        };
                        if self.length(&name)?.is_none_or(|mine| mine < length) {
                            return Err(other());
                        }
                        let mine = tail_of(&self.folder.join(&name), length)
                            .map_err(|e| End::Again(format!("{name}: {e}")))?;
                        if mine != tail {
                            return Err(other());
                        }
                        self.sent.insert(name, length);
                        if let Name::Log(number) = file {
                            self.begun = match self.begun {
                                Begun::From(first) => Begun::From(first.min(number)),
                                _ => Begun::From(number),
                            };
                        }
                    }
                    _ => return Err(End::Never(format!("the keeper has {name:?}"))),
                },
                _ => return Err(End::Never("the keeper says what it should not".into())),
            }
        }
    }
}

fn refused(again: bool, why: String) -> End {
    let why = format!("the keeper refuses: {why}");
    if again {
        End::Again(why)
    } else {
        End::Never(why)
    }
}

/// The bytes of a file made whole; `None` when it is not there.
fn read_whole(path: &Path) -> Result<Option<Vec<u8>>, End> {
    let failed = |e: io::Error| End::Again(format!("{}: {e}", path.display()));
    let file = match oa_sealed::open_regular(path) {
        Ok((file, _)) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed(e)),
    };
    let mut bytes = Vec::new();
    file.take(MOST_WHOLE)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    Ok(Some(bytes))
}

/// Whether the engine that holds the lock at `path` is gone. The lock is looked at and let go at once,
/// and shared, so that a standby on this machine can still have it.
fn engine_gone(path: &Path) -> bool {
    let Ok((file, _)) = oa_sealed::open_regular(path) else {
        return false;
    };
    match file.try_lock_shared() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => false,
    }
}

/// What tells the folder of one life of a log from any other: its place on the disk and when it was made.
/// Not its name or its bytes, which another life can share.
fn life_of(folder: &Path) -> io::Result<Life> {
    // seal-allow: the number and times of a session's own folder; nothing in it is read
    let of = std::fs::metadata(folder)?;
    let made = of.created()?.duration_since(std::time::UNIX_EPOCH);
    let made = u64::try_from(made.unwrap_or_default().as_nanos()).unwrap_or(u64::MAX);
    let mut life = [0; 16];
    let bytes = of.ino().to_le_bytes().into_iter().chain(made.to_le_bytes());
    for (to, from) in life.iter_mut().zip(bytes) {
        *to = from;
    }
    Ok(life)
}

/// The log of the folder, once it is there.
fn log_of(folder: &Path, stop: &AtomicBool) -> Result<Option<String>, String> {
    while !stop.load(Ordering::Acquire) {
        let mut logs = names_in(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // A log that began from a state has no file under its own name: its list says it.
        logs = (logs.iter())
            .map(|name| name.strip_suffix(names::BEFORE).unwrap_or(name))
            .filter(|name| names::is_log(name))
            .map(str::to_owned)
            .collect();
        logs.dedup();
        if logs.len() > 1 {
            return Err(format!("{}: more than one log", folder.display()));
        }
        if let Some(log) = logs.pop() {
            return Ok(Some(log));
        }
        std::thread::sleep(AGAIN);
    }
    Ok(None)
}

/// Says each file of the folder that is of neither kind, once.
fn say_unsent(folder: &Path, log: &str, said: &mut BTreeSet<String>) {
    let weather = format!("{log}{}", names::WEATHER);
    let own = [names::LOCK, names::SERVED].map(|end| format!("{log}{end}"));
    let beside = [&own[..], std::slice::from_ref(&weather)].concat();
    let mut names = names_in(folder).unwrap_or_default();
    // A state or a list still being written has a name of its writer's.
    names.retain(|name| {
        let not_said = beside.contains(name) || names::is_between(log, name);
        !not_said && Name::of(log, name).is_none() && !name.contains(".new-")
    });
    for name in names_in(&folder.join(&weather)).unwrap_or_default() {
        if Name::of(log, &name) != Some(Name::Weather) {
            names.push(format!("{weather}/{name}"));
        }
    }
    for name in names {
        if said.len() < SAID_MOST && said.insert(name.clone()) {
            eprintln!("oa-log-link: not sent: {name}");
        }
    }
}

/// What the keeper says while the files are sent.
enum Heard {
    Pair(u64, u64),
    /// It has taken a piece of a state.
    Took,
}

/// Reads what the keeper says: each word, then why the connection ended.
fn listen_to(mut from: UnixStream) -> io::Result<Receiver<Result<Heard, End>>> {
    let (tell, told) = channel();
    std::thread::Builder::new()
        .name("keeper".into())
        .spawn(move || loop {
            let heard = match Message::read(&mut from) {
                Ok(Message::Pair { received, synced }) => Ok(Heard::Pair(received, synced)),
                Ok(Message::Took) => Ok(Heard::Took),
                Ok(Message::Refused { again, why }) => Err(refused(again, why)),
                Ok(_) => Err(End::Never("the keeper says what it should not".into())),
                Err(bad) => Err(End::Again(bad.to_string())),
            };
            let last = heard.is_err();
            if tell.send(heard).is_err() || last {
                return;
            }
        })?;
    Ok(told)
}

/// One connection: what the keeper has, and then everything as it comes.
fn connected(
    session: &mut Session<'_>,
    said: &mut Said,
    unsent: &mut BTreeSet<String>,
    stop: &AtomicBool,
) -> Result<(), End> {
    let life = life_of(session.folder).map_err(|e| End::Again(format!("the folder: {e}")))?;
    session.say(&Message::Hello(session.log.to_owned(), life))?;
    session.have()?;
    let told = listen_to(session.link.try_clone().map_err(link)?).map_err(link)?;
    let (mut asked_at, mut looked_at) = (None::<Instant>, None::<Instant>);
    while !stop.load(Ordering::Acquire) {
        let mut ended = None;
        loop {
            match told.try_recv() {
                Ok(Ok(Heard::Pair(received, synced))) => said.put(received, synced),
                Ok(Ok(Heard::Took)) => session.ahead.took(),
                Ok(Err(end)) => ended = Some(end),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    ended.get_or_insert(End::Again("the link ended".into()));
                    break;
                }
            }
        }
        if let Some(end) = ended {
            return Err(end);
        }
        let due = |at: Option<Instant>| at.is_none_or(|at| at.elapsed() >= ASK_EVERY);
        if said.asked() || due(asked_at) {
            session.say(&Message::Ask)?;
            asked_at = Some(Instant::now());
        }
        if due(looked_at) {
            said.still_own()?;
            say_unsent(session.folder, session.log, unsent);
            looked_at = Some(Instant::now());
        }
        let at_once = match session.round() {
            Ok(at_once) => at_once,
            Err(end) => {
                // A refusal that the keeper sent says more than the write that then failed.
                let why = told.recv_timeout(AGAIN);
                return Err(match why {
                    Ok(Err(refusal @ End::Never(_))) => refusal,
                    _ => end,
                });
            }
        };
        // Whoever waits on the numbers has them as soon as the keeper does, not at the next quarter second.
        if std::mem::take(&mut session.grew) && !said.listeners.is_empty() {
            session.say(&Message::Ask)?;
            asked_at = Some(Instant::now());
        }
        if !at_once {
            std::thread::sleep(POLL);
        }
    }
    Err(End::Stopped)
}

/// Sends the files of the live session in `folder` to the keeper that listens on `socket`, and goes on
/// over each new link, until `stop` is set. An error says why nothing of this folder can be sent there.
pub fn send(
    folder: &Path,
    socket: &Path,
    options: Options,
    stop: &AtomicBool,
) -> Result<(), String> {
    // A numbered file's header goes in one message, and no message is longer than the longest.
    let header = usize::try_from(names::HEADER_BYTES).unwrap_or(CHUNK);
    let options = Options {
        chunk: options.chunk.clamp(header, CHUNK),
        ..options
    };
    let mut said = Said::open(socket)?;
    let Some(log) = log_of(folder, stop)? else {
        return Ok(());
    };
    let (mut unsent, mut last) = (BTreeSet::new(), String::new());
    while !stop.load(Ordering::Acquire) {
        if let Err(End::Never(why)) = said.still_own() {
            return Err(why);
        }
        let why = match UnixStream::connect(socket) {
            Err(e) => format!("{}: {e}", socket.display()),
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(SILENT))
                    .and_then(|()| stream.set_write_timeout(Some(SILENT)))
                    .map_err(|e| e.to_string())?;
                let mut session = Session {
                    folder,
                    log: &log,
                    options,
                    link: stream,
                    sent: BTreeMap::new(),
                    open: BTreeMap::new(),
                    weather: BTreeSet::new(),
                    marks: BTreeMap::new(),
                    told_gone: false,
                    first: true,
                    grew: false,
                    begun: Begun::No,
                    state: None,
                    state_sent: 0,
                    ahead: Ahead::default(),
                    waiting_said: false,
                };
                let ended = connected(&mut session, &mut said, &mut unsent, stop);
                // The thread that reads ends with the link.
                let _ = session.link.shutdown(std::net::Shutdown::Both);
                match ended {
                    Ok(()) | Err(End::Stopped) => return Ok(()),
                    Err(End::Never(why)) => return Err(why),
                    Err(End::Again(why)) => why,
                }
            }
        };
        // A link that stays cut is said once.
        if why != last {
            eprintln!("oa-log-link: {why}");
            last = why;
        }
        std::thread::sleep(AGAIN);
    }
    Ok(())
}
