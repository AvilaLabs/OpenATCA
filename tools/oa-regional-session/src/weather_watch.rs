//! The watched directory of weather files, read on its own thread, and the store of the files the
//! input log names (OA-WX-021).
//!
//! The log record of a file holds its size and SHA-256. The bytes go once, by that digest, into a
//! store beside the log, which a replay reads and checks. The store keeps every file until its
//! bytes are needed for a new one, and then removes the oldest of those it wrote. The thread
//! reads, hashes, stores and decodes, so the engine's thread is given a decoded grid and does none
//! of it.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use oa_wx::{Mosaic, Trouble};

use crate::input_log_set::FileSet;
use crate::weather::{WeatherFile, MAX_FILE_BYTES};

/// The most bytes of files one store holds: 1,041 files of the sample's 2.06 MB, which at one every
/// two minutes is 34 hours.
pub const MAX_STORE_BYTES: u64 = 2 << 30;
/// The names tried for a file of the store while it is written, when others are there.
const PART_NAMES: usize = 16;
/// The newest names of the directory that are kept while it is listed, at each cutoff.
const MAX_NAMES: usize = 8;
/// The looks at which a file that does not decode must be unchanged before it is refused: until
/// then it may still be being written.
const SETTLED_LOOKS: u32 = 2;

/// The decoded grid of a file, or the decoder's words for its refusal.
pub type Decoded = Result<Arc<Mosaic>, String>;

/// What the directory gave at a cutoff, for the engine to take.
#[derive(Clone, Debug)]
// A7.2: cold enum, size guard waived; at most a few per cutoff.
pub enum WeatherEvent {
    /// A file, with what it decodes to; `None` for one too long to read.
    File(WeatherFile, Option<Decoded>),
    /// Something wrong with the input began (`true`) or ended.
    Trouble(Trouble, bool),
}

/// The store directory of the log at `log`: `<log>.weather`.
pub fn store_of(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".weather");
    PathBuf::from(name)
}

/// The files of one log, by digest.
#[derive(Debug)]
// A7.2: cold struct, size guard waived; one per run.
pub(crate) struct WeatherStore {
    dir: PathBuf,
    held: u64,
    bound: u64,
    /// The files this store wrote, by the time of the cutoff that last gave each and its digest,
    /// with its length. A file that was there before is not among them and is never removed.
    ours: BTreeMap<(i64, [u8; 32]), u64>,
}

impl WeatherStore {
    pub(crate) fn new(dir: PathBuf, bound: u64) -> WeatherStore {
        // seal-allow: lists the store this run writes beside its log, for the sizes; opens nothing
        let held = std::fs::read_dir(&dir).map_or(0, |entries| {
            entries
                .filter_map(|entry| entry.ok()?.metadata().ok())
                .map(|data| data.len())
                .fold(0, u64::saturating_add)
        });
        WeatherStore {
            dir,
            held,
            bound,
            ours: BTreeMap::new(),
        }
    }

    /// Puts `bytes` in the store under `sha256` at the cutoff at `at_s`, durable before it returns.
    /// Whether it is there: not when there is no room for it even without this store's own files, or
    /// it cannot be written.
    pub(crate) fn put(&mut self, sha256: &[u8; 32], bytes: &[u8], at_s: i64) -> bool {
        let there = fetch(&self.dir, sha256).is_ok();
        // One of ours given again is as new as this cutoff.
        let before = self.ours.keys().find(|(_, held)| held == sha256).copied();
        if let Some(length) = before
            .filter(|_| there)
            .and_then(|key| self.ours.remove(&key))
        {
            self.ours.insert((at_s, *sha256), length);
        }
        if there {
            return true;
        }
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if !self.make_room(length) {
            return false;
        }
        let written = self.write(&oa_sha256::to_hex(sha256), bytes).is_ok();
        if written {
            self.held = self.held.saturating_add(length);
            self.ours.insert((at_s, *sha256), length);
        }
        written
    }

    /// Whether `length` more bytes fit, once the oldest files of this store that are in their way are
    /// removed; none is when removing all of them would not do. One that cannot be removed stays on
    /// the list for the next time, and the one after it goes. One whose bytes are no longer what was
    /// written is not ours any more and stays.
    fn make_room(&mut self, length: u64) -> bool {
        let ours = self
            .ours
            .values()
            .fold(0, |sum: u64, n| sum.saturating_add(*n));
        let others = self.held.saturating_sub(ours);
        if others.saturating_add(length) > self.bound {
            return false;
        }
        let oldest_first: Vec<(i64, [u8; 32])> = self.ours.keys().copied().collect();
        for key in oldest_first {
            if self.held.saturating_add(length) <= self.bound {
                break;
            }
            if fetch(&self.dir, &key.1).is_ok() {
                let path = self.dir.join(oa_sha256::to_hex(&key.1));
                if std::fs::remove_file(path).is_err() {
                    continue;
                }
                let gone = self.ours.get(&key).copied().unwrap_or(0);
                self.held = self.held.saturating_sub(gone);
            }
            self.ours.remove(&key);
        }
        self.held.saturating_add(length) <= self.bound
    }

    /// Writes the file whole under another name and then gives it its own. A name of that kind that
    /// is already there is not this store's to remove: the next is taken.
    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|error| error.to_string())?;
        let (part, mut file) = (0..PART_NAMES)
            .map(|n| self.dir.join(format!("{name}.{n}.part")))
            .find_map(|part| Some((part.clone(), crate::input_log_file::create_new(&part).ok()?)))
            .ok_or("no file can be made in the store")?;
        let written = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| std::fs::rename(&part, self.dir.join(name)));
        if written.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        written.map_err(|error| error.to_string())
    }
}

/// The bytes of the file `sha256` in the store at `dir`, or why they cannot be had.
pub(crate) fn fetch(dir: &Path, sha256: &[u8; 32]) -> Result<Vec<u8>, &'static str> {
    let (file, size) = oa_sealed::open_regular(&dir.join(oa_sha256::to_hex(sha256)))
        .map_err(|_| "is not in the store")?;
    let cap = u64::try_from(MAX_FILE_BYTES).map_err(|_| "is too long")?;
    if size > cap {
        return Err("is too long");
    }
    let mut bytes = Vec::new();
    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot be read")?;
    if oa_sha256::sha256(&bytes) != *sha256 {
        return Err("does not have its SHA-256");
    }
    Ok(bytes)
}

/// Where a replay reads the files its log names, and what it could not have.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived; one per replay.
pub struct WeatherReplay {
    pub dir: PathBuf,
    /// The logs that wrote the files before this log's own (`<log>.before`), with the numbers of
    /// their files: each has its store beside it.
    before: Vec<(u32, u32, PathBuf)>,
    /// The store of the log a rebuild writes, which is given each file the rebuild reads, and a
    /// count that orders them.
    keep: Option<Arc<Mutex<(WeatherStore, i64)>>>,
    /// One line for each file the log names that was not drawn.
    pub missing: Arc<Mutex<Vec<String>>>,
    /// Whether the picture is not the session's now: from a file that could not be had until a later
    /// one is shown.
    pub(crate) lost: Arc<AtomicBool>,
}

impl WeatherReplay {
    pub fn new(dir: PathBuf) -> WeatherReplay {
        WeatherReplay {
            dir,
            before: Vec::new(),
            keep: None,
            missing: Arc::default(),
            lost: Arc::default(),
        }
    }

    /// The replay of the log at `log`, of its own store and those of the logs before it. A list
    /// that cannot be read is refused by the reader of the log's files.
    pub fn of(log: &Path) -> WeatherReplay {
        let mut replay = WeatherReplay::new(store_of(log));
        if let Ok(files) = FileSet::of(log) {
            let before = files.logs_before();
            replay.before = before.map(|(a, b, log)| (a, b, log.to_owned())).collect();
        }
        replay
    }

    /// As one that rebuilds into the log at `log`: a record of that log's files finds its file
    /// beside it. It takes half of a store's bound, so that the engine that serves from there has
    /// room for its own files.
    pub(crate) fn keeping(mut self, log: Option<&Path>) -> WeatherReplay {
        let store = log.map(|log| WeatherStore::new(store_of(log), MAX_STORE_BYTES / 2));
        self.keep = store.map(|store| Arc::new(Mutex::new((store, 0))));
        self
    }

    /// The bytes of `sha256` from the first store that has them.
    fn bytes(&self, sha256: &[u8; 32]) -> Result<Vec<u8>, String> {
        let mut found = fetch(&self.dir, sha256);
        for (_, _, log) in self.before.iter().rev() {
            found = found.or_else(|why| fetch(&store_of(log), sha256).map_err(|_| why));
        }
        found.map_err(|why| {
            let mut why = format!("{why} ({})", self.dir.display());
            for (first, last, log) in self.before.iter().filter(|(_, _, log)| !log.exists()) {
                let log = log.display();
                why.push_str(&format!(
                    "; files {first} to {last} of this log are at {log}, which is not there"
                ));
            }
            why
        })
    }

    pub(crate) fn set_lost(&self, lost: bool) {
        self.lost.store(lost, Ordering::Relaxed);
    }

    /// The decoded file `sha256`; `None`, and a line, when the store does not give it.
    pub(crate) fn decoded(&self, sha256: &[u8; 32]) -> Option<Decoded> {
        match self.bytes(sha256) {
            Ok(bytes) => {
                if let Some(Ok(mut keep)) = self.keep.as_ref().map(|keep| keep.lock()) {
                    let (store, count) = &mut *keep;
                    *count += 1;
                    // One not taken is named by the replay that lacks it.
                    store.put(sha256, &bytes, *count);
                }
                Some(decode(&bytes))
            }
            Err(why) => {
                let line = format!(
                    "weather file {} {why}: not drawn",
                    oa_sha256::to_hex(sha256),
                );
                if let Ok(mut missing) = self.missing.lock() {
                    missing.push(line);
                }
                None
            }
        }
    }

    /// The lines of the files not drawn so far.
    pub fn missing_lines(&self) -> Vec<String> {
        self.missing
            .lock()
            .map_or_else(|_| Vec::new(), |m| m.clone())
    }
}

/// Decodes a file to what the layer is made from, without its 24,500,000 samples.
pub(crate) fn decode(bytes: &[u8]) -> Decoded {
    let mut mosaic = oa_wx::decode_gz(bytes).map_err(|error| error.to_string())?;
    mosaic.drop_samples();
    Ok(Arc::new(mosaic))
}

/// How a file was when it was looked at. One that differs has been written since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; at most `MAX_NAMES`.
struct Look {
    length: u64,
    modified: Option<SystemTime>,
}

/// What is known of a name that has been looked at.
#[derive(Debug)]
// A7.2: cold enum, size guard waived; at most `MAX_NAMES`.
enum Seen {
    /// Given to the engine, or no newer than what was, as it then was: it is read again when it
    /// changes, and given again when its bytes did.
    Taken { look: Look, sha256: [u8; 32] },
    /// It did not decode: it may still be being written.
    Waiting {
        look: Look,
        /// The looks since at which it was the same.
        same: u32,
    },
}

/// The work of the thread: one look at the directory for each cutoff.
#[derive(Debug)]
// A7.2: cold struct, size guard waived; one per run.
struct Scanner {
    dir: PathBuf,
    store: Option<WeatherStore>,
    seen: BTreeMap<String, Seen>,
    /// The newest file given that decoded: the time its name states and the name, or its valid time
    /// and no name when its name states none. A file before it is not given: the engine would pass it
    /// over, and a replay without the newer one would show it.
    newest: (i64, String),
    directory_unread: bool,
    file_unread: bool,
}

/// What became of one name at one cutoff.
// A7.2: cold enum, size guard waived; transient.
enum Attempt {
    Event(WeatherFile, Option<Decoded>, Look),
    /// Nothing new: it was given before, or may still be being written.
    Nothing,
    Unread,
}

impl Scanner {
    fn new(dir: PathBuf, store: Option<PathBuf>) -> Scanner {
        Scanner {
            dir,
            store: store.map(|dir| WeatherStore::new(dir, MAX_STORE_BYTES)),
            seen: BTreeMap::new(),
            newest: (i64::MIN, String::new()),
            directory_unread: false,
            file_unread: false,
        }
    }

    /// The newest names of the product that are due at `latest`, by the time each states and
    /// then by name; a name that states none is older than every one that does.
    fn newest(&self, latest: i64) -> std::io::Result<BTreeSet<(i64, String)>> {
        let mut kept = BTreeSet::new();
        // seal-allow: lists the names of the watched directory; a file is read through the guard
        for entry in std::fs::read_dir(&self.dir)? {
            let Ok(name) = entry?.file_name().into_string() else {
                continue;
            };
            if !name.ends_with(".grib2.gz") {
                continue;
            }
            let time = time_of_name(&name);
            if time.is_some_and(|t| t > latest) {
                continue;
            }
            kept.insert((time.unwrap_or(i64::MIN), name));
            if kept.len() > MAX_NAMES {
                kept.pop_first();
            }
        }
        Ok(kept)
    }

    /// What there is for the engine at the cutoff at `receipt_ns`: at most one file, the newest
    /// that has not been taken and can be, and the troubles that began or ended.
    fn scan(&mut self, receipt_ns: i64) -> Vec<WeatherEvent> {
        let latest = receipt_ns
            .div_euclid(1_000_000_000)
            .saturating_add(oa_wx::FUTURE_TOLERANCE_S);
        let mut events = Vec::new();
        let listed = self.newest(latest);
        change(
            &mut self.directory_unread,
            listed.is_err(),
            Trouble::Directory,
            &mut events,
        );
        let Ok(kept) = listed else {
            return events;
        };
        self.seen
            .retain(|name, _| kept.iter().any(|(_, kept)| kept == name));
        let mut unread = false;
        for (time, name) in kept.iter().rev() {
            let timed = *time > i64::MIN;
            if timed && (*time, name) < (self.newest.0, &self.newest.1) {
                continue;
            }
            match self.attempt(name, timed, receipt_ns.div_euclid(1_000_000_000)) {
                Attempt::Event(file, decoded, look) => {
                    // One that does not decode or is too long leaves the ones before it to be given.
                    if let Some(Ok(mosaic)) = &decoded {
                        let given = match timed {
                            true => (*time, name.clone()),
                            false => (mosaic.valid_s, String::new()),
                        };
                        // The engine refuses one valid later than this.
                        if given.0 <= latest && given > self.newest {
                            self.newest = given;
                        }
                    }
                    let taken = Seen::Taken {
                        look,
                        sha256: file.sha256,
                    };
                    self.seen.insert(name.clone(), taken);
                    events.push(WeatherEvent::File(file, decoded));
                    break;
                }
                Attempt::Nothing => {}
                Attempt::Unread => unread = true,
            }
        }
        change(&mut self.file_unread, unread, Trouble::File, &mut events);
        events
    }

    fn open(&self, name: &str) -> Option<(std::fs::File, Look)> {
        let (file, length) = oa_sealed::open_regular(&self.dir.join(name)).ok()?;
        let modified = file.metadata().and_then(|data| data.modified()).ok();
        Some((file, Look { length, modified }))
    }

    /// Reads `name` when there is something new in it. One whose name states no time, not `timed`, is
    /// given only when its data are newer than those given before.
    fn attempt(&mut self, name: &str, timed: bool, at_s: i64) -> Attempt {
        let opened = self.open(name);
        let (mut before, mut settled) = (None, false);
        match (self.seen.get_mut(name), &opened) {
            // What was given stands when it cannot be read again.
            (Some(Seen::Taken { .. }), None) => return Attempt::Nothing,
            (Some(Seen::Taken { look, sha256 }), Some((_, now))) => {
                if look == now {
                    return Attempt::Nothing;
                }
                before = Some(*sha256);
            }
            (Some(Seen::Waiting { look, same }), Some((_, now))) if look == now => {
                *same += 1;
                settled = *same >= SETTLED_LOOKS;
                if !settled {
                    return Attempt::Nothing;
                }
            }
            _ => {}
        }
        let Some((file, look)) = opened else {
            return Attempt::Unread;
        };
        let cap = u64::try_from(MAX_FILE_BYTES).unwrap_or(u64::MAX);
        let mut bytes = Vec::new();
        if look.length <= cap
            && file
                .take(cap.saturating_add(1))
                .read_to_end(&mut bytes)
                .is_err()
        {
            return Attempt::Unread;
        }
        let size = look
            .length
            .max(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let long = size > cap;
        let sha256 = if long {
            [0; 32]
        } else {
            oa_sha256::sha256(&bytes)
        };
        if before == Some(sha256) {
            self.seen
                .insert(name.to_owned(), Seen::Taken { look, sha256 });
            return Attempt::Nothing;
        }
        if long {
            let stored = true;
            let file = WeatherFile {
                size,
                sha256,
                stored,
            };
            return Attempt::Event(file, None, look);
        }
        let decoded = decode(&bytes);
        if decoded.is_err() && !settled {
            self.seen
                .insert(name.to_owned(), Seen::Waiting { look, same: 0 });
            return Attempt::Nothing;
        }
        if !timed && matches!(&decoded, Ok(m) if m.valid_s <= self.newest.0) {
            self.seen
                .insert(name.to_owned(), Seen::Taken { look, sha256 });
            return Attempt::Nothing;
        }
        // With no log there is nothing to replay and no store to miss from.
        let stored = self
            .store
            .as_mut()
            .is_none_or(|store| store.put(&sha256, &bytes, at_s));
        let file = WeatherFile {
            size,
            sha256,
            stored,
        };
        Attempt::Event(file, Some(decoded), look)
    }
}

fn change(held: &mut bool, now: bool, trouble: Trouble, events: &mut Vec<WeatherEvent>) {
    if *held != now {
        *held = now;
        events.push(WeatherEvent::Trouble(trouble, now));
    }
}

/// A watched directory, listed on its own thread: what each look at it gives, a cutoff at a time.
#[derive(Debug)]
// A7.2: cold struct, size guard waived; one per run.
pub struct Watch<E> {
    requests: Option<Sender<i64>>,
    replies: Receiver<Vec<E>>,
    /// A run that is driven as fast as it goes waits for the thread; a live one never does.
    wait: bool,
    asked: bool,
    ended: bool,
    /// What is said, once, when the thread has ended.
    stopped: E,
}

/// The directory a run watches for new files of the product; only names ending `.grib2.gz` are
/// read.
pub type WeatherWatch = Watch<WeatherEvent>;

impl Watch<WeatherEvent> {
    /// Watches `dir`, putting what it takes into `store` when the run keeps a log.
    pub fn new(dir: PathBuf, store: Option<PathBuf>, wait: bool) -> WeatherWatch {
        let mut scanner = Scanner::new(dir, store);
        let stopped = WeatherEvent::Trouble(Trouble::Stopped, true);
        Watch::spawn("oa-wx-reader", move |at| scanner.scan(at), stopped, wait)
    }
}

impl<E: Clone + Send + 'static> Watch<E> {
    pub(crate) fn spawn(
        name: &str,
        mut scan: impl FnMut(i64) -> Vec<E> + Send + 'static,
        stopped: E,
        wait: bool,
    ) -> Watch<E> {
        let (requests, asked) = channel::<i64>();
        let (answer, replies) = channel();
        // A thread that does not start leaves the channels closed, which the first cutoff states.
        let _ = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while let Ok(receipt_ns) = asked.recv() {
                    if answer.send(scan(receipt_ns)).is_err() {
                        break;
                    }
                }
            });
        Watch {
            requests: Some(requests),
            replies,
            wait,
            asked: false,
            ended: false,
            stopped,
        }
    }

    /// What to log before the cutoff at `receipt_ns`. A live run takes what the thread has
    /// finished and asks for the next look, without waiting.
    pub fn before_cutoff(&mut self, receipt_ns: i64) -> Vec<E> {
        let mut events = Vec::new();
        if self.ended {
            return events;
        }
        if self.asked && !self.wait {
            match self.replies.try_recv() {
                Ok(found) => {
                    events = found;
                    self.asked = false;
                }
                Err(TryRecvError::Empty) => return events,
                Err(TryRecvError::Disconnected) => return self.stopped(),
            }
        }
        let sent = self
            .requests
            .as_ref()
            .is_some_and(|requests| requests.send(receipt_ns).is_ok());
        if !sent {
            events.extend(self.stopped());
            return events;
        }
        self.asked = true;
        if self.wait {
            match self.replies.recv() {
                Ok(found) => events = found,
                Err(_) => return self.stopped(),
            }
            self.asked = false;
        }
        events
    }

    fn stopped(&mut self) -> Vec<E> {
        self.ended = true;
        vec![self.stopped.clone()]
    }

    /// Ends the thread, as a fault in it would.
    #[cfg(test)]
    pub(crate) fn end_thread(&mut self) {
        self.requests = None;
    }
}

/// The time a name of the product states (`..._YYYYMMDD-HHMMSS.grib2.gz`), seconds since the
/// Unix epoch.
fn time_of_name(name: &str) -> Option<i64> {
    let stem = name.strip_suffix(".grib2.gz")?;
    let stamp = stem.get(stem.len().checked_sub(15)?..)?;
    let number = |from: usize, to: usize| -> Option<i64> {
        let digits = stamp.get(from..to)?;
        digits.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
        digits.parse().ok()
    };
    (stamp.get(8..9)? == "-").then_some(())?;
    let (year, month, day) = (number(0, 4)?, number(4, 6)?, number(6, 8)?);
    let (hour, minute, second) = (number(9, 11)?, number(11, 13)?, number(13, 15)?);
    // Days from the civil date: March begins the year, so the leap day is its last.
    let y = year - i64::from(month <= 2);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = y.rem_euclid(400) * 365 + y.rem_euclid(400) / 4 - y.rem_euclid(400) / 100;
    let days = y.div_euclid(400) * 146_097 + day_of_era + day_of_year - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
#[path = "weather_watch_tests.rs"]
mod tests;
