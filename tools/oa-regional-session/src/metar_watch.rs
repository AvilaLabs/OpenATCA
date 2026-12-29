//! The watched directory of altimeter reports (OA-MSAW-094), read on the thread a weather
//! directory is read on ([`crate::weather_watch`]), with its store beside the log.
//!
//! Every new or changed file is taken, unlike the weather picture's newest only: each holds reports
//! of its own.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::msaw_provider::qnh::decode::{self, FileReports, MAX_FILE_BYTES};
use crate::weather_watch::{Watch, WeatherStore, MAX_STORE_BYTES};

/// The most files taken at one cutoff: at one a cutoff, every US station's report of an hour.
pub const MAX_FILES_A_LOOK: usize = 64;
/// The most names looked at; the directory's writer is to remove what is old.
const MAX_NAMES: usize = 16_384;
/// The looks at which a file that does not parse must be unchanged before it is refused.
const SETTLED_LOOKS: u32 = 2;

/// What may be wrong with the directory, one bit each.
pub const TROUBLE_DIRECTORY: u8 = 1;
pub const TROUBLE_FILE: u8 = 2;
pub const TROUBLE_STOPPED: u8 = 4;
pub const TROUBLE_TOO_MANY: u8 = 8;

#[derive(Clone, Debug, PartialEq)]
// A7.2: cold enum, size guard waived; at most `MAX_FILES_A_LOOK` a cutoff.
pub enum MetarEvent {
    File {
        size: u64,
        sha256: [u8; 32],
        stored: bool,
        found: FileReports,
    },
    /// Something wrong with the input began (`true`) or ended.
    Trouble(u8, bool),
}

pub type MetarWatch = Watch<MetarEvent>;

/// The store directory of the log at `log`: `<log>.metar`.
pub fn store_of(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".metar");
    PathBuf::from(name)
}

/// Watches `dir`, putting what it takes into `store` when the run keeps a log.
pub fn watch(dir: PathBuf, store: Option<PathBuf>, wait: bool) -> MetarWatch {
    let mut scanner = Scanner::new(dir, store);
    let stopped = MetarEvent::Trouble(TROUBLE_STOPPED, true);
    Watch::spawn("oa-metar-reader", move |at| scanner.scan(at), stopped, wait)
}

/// How a file was when it was looked at, and what became of it.
#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived; at most `MAX_NAMES`.
struct Seen {
    length: u64,
    modified: Option<SystemTime>,
    /// The digest it was taken with, or the looks it has stood unparsed.
    taken: Result<[u8; 32], u32>,
}

#[derive(Debug)]
// A7.2: cold struct, size guard waived; one per run.
struct Scanner {
    dir: PathBuf,
    store: Option<WeatherStore>,
    seen: BTreeMap<String, Seen>,
    wrong: u8,
}

impl Scanner {
    fn new(dir: PathBuf, store: Option<PathBuf>) -> Scanner {
        Scanner {
            dir,
            store: store.map(|dir| WeatherStore::new(dir, MAX_STORE_BYTES)),
            seen: BTreeMap::new(),
            wrong: 0,
        }
    }

    /// The report files of the directory by name, with their length and time of change.
    fn listed(&self) -> std::io::Result<BTreeMap<String, (u64, Option<SystemTime>)>> {
        let mut names = BTreeMap::new();
        // seal-allow: lists the watched directory; a file is read through the guard
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.ends_with(".xml") && !name.ends_with(".json") {
                continue;
            }
            // One gone since the listing is not there to be read.
            let Ok(data) = entry.metadata() else {
                continue;
            };
            names.insert(name, (data.len(), data.modified().ok()));
            if names.len() > MAX_NAMES {
                names.pop_first();
            }
        }
        Ok(names)
    }

    fn set(&mut self, trouble: u8, now: bool, events: &mut Vec<MetarEvent>) {
        if (self.wrong & trouble != 0) != now {
            self.wrong ^= trouble;
            events.push(MetarEvent::Trouble(trouble, now));
        }
    }

    fn scan(&mut self, receipt_ns: i64) -> Vec<MetarEvent> {
        let at_s = receipt_ns.div_euclid(1_000_000_000);
        let mut events = Vec::new();
        let listed = self.listed();
        self.set(TROUBLE_DIRECTORY, listed.is_err(), &mut events);
        let Ok(names) = listed else {
            return events;
        };
        self.set(TROUBLE_TOO_MANY, names.len() >= MAX_NAMES, &mut events);
        self.seen.retain(|name, _| names.contains_key(name));
        let (mut unread, mut files) = (false, 0);
        for (name, (length, modified)) in names {
            if files >= MAX_FILES_A_LOOK {
                break;
            }
            let before = self.seen.get(&name).copied();
            let unchanged = before.filter(|s| s.length == length && s.modified == modified);
            let waited = match unchanged.map(|s| s.taken) {
                Some(Ok(_)) => continue,
                Some(Err(looks)) => looks + 1,
                None => 0,
            };
            match self.take(&name, at_s, waited >= SETTLED_LOOKS) {
                Some((size, sha256, stored, found)) => {
                    let taken = match found {
                        Some(found) => {
                            // The same bytes again are nothing new.
                            if before.is_none_or(|s| s.taken != Ok(sha256)) {
                                files += 1;
                                events.push(MetarEvent::File {
                                    size,
                                    sha256,
                                    stored,
                                    found,
                                });
                            }
                            Ok(sha256)
                        }
                        None => Err(waited),
                    };
                    let seen = Seen {
                        length,
                        modified,
                        taken,
                    };
                    self.seen.insert(name, seen);
                }
                None => unread = true,
            }
        }
        self.set(TROUBLE_FILE, unread, &mut events);
        events
    }

    /// Reads one file: its size, digest, whether it was stored and what it gave, or nothing yet for
    /// one that does not parse and may still be being written. `None` when it cannot be read.
    #[allow(clippy::type_complexity)]
    fn take(
        &mut self,
        name: &str,
        at_s: i64,
        settled: bool,
    ) -> Option<(u64, [u8; 32], bool, Option<FileReports>)> {
        let (file, size) = oa_sealed::open_regular(&self.dir.join(name)).ok()?;
        let cap = u64::try_from(MAX_FILE_BYTES).unwrap_or(u64::MAX);
        if size > cap {
            let found = FileReports {
                refused: 1,
                ..FileReports::default()
            };
            return Some((size, [0; 32], true, Some(found)));
        }
        let mut bytes = Vec::new();
        file.take(cap).read_to_end(&mut bytes).ok()?;
        let sha256 = oa_sha256::sha256(&bytes);
        let found = decode::reports(&bytes, at_s);
        if !found.parsed && !settled {
            return Some((size, sha256, true, None));
        }
        // With no log there is nothing to store beside.
        let stored = self
            .store
            .as_mut()
            .is_none_or(|store| store.put(&sha256, &bytes, at_s));
        Some((size, sha256, stored, Some(found)))
    }
}

#[cfg(test)]
#[path = "metar_watch_tests.rs"]
mod tests;
