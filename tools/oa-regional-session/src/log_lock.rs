//! Which engine an input log belongs to (OA-REG-138). Shell (B1, B3).
//!
//! The program that writes a log holds a lock on a file beside it for as long as it has the log. The
//! system frees the lock when the process is gone, however it ended, and keeps it while the process
//! only hangs, so a free lock says that nothing writes the log any more. One standby then marks
//! itself the successor, under a name that can be made once.
//!
//! A copy of a log that another program keeps (OA-REG-151) is marked as one. Its lock is that
//! program's, and is freed as well when the program dies, so there the engine is gone only when the
//! program has also marked that it is.

use crate::input_log_file::create_new;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

fn beside(log: &Path, extension: &str) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(extension);
    PathBuf::from(name)
}

/// The file whose lock the writer of `log` holds: `<log>.lock`. The file itself says nothing.
pub fn lock_path(log: &Path) -> PathBuf {
    beside(log, ".lock")
}

/// The file that names the log of the one standby that went on from `log`: `<log>.successor`.
pub fn successor_path(log: &Path) -> PathBuf {
    beside(log, ".successor")
}

/// The mark that says `log` is a copy another program keeps: `<log>.copy`, made before the log's lock.
pub fn copy_path(log: &Path) -> PathBuf {
    beside(log, ".copy")
}

/// The mark in a copy that says its engine is gone and the copy is whole: `<log>.gone`.
pub fn gone_path(log: &Path) -> PathBuf {
    beside(log, ".gone")
}

/// Marks the copy `log` whole, as its keeper does when the sender has said that the engine is gone: here
/// an operator has said so (OA-REG-144). The caller has ended the keeper.
pub fn mark_gone(log: &Path) -> Result<(), String> {
    let path = gone_path(log);
    oa_sealed::refuse(&path)?;
    let made = || {
        File::create(&path)?;
        let folder = path.parent().ok_or(std::io::ErrorKind::NotFound)?;
        oa_sealed::open(folder)?.sync_all()
    };
    made().map_err(|error: std::io::Error| format!("{}: {error}", path.display()))
}

/// Takes the lock of `log` for its writer, before the log is there to be read. It is held until the
/// file returned is dropped.
pub(crate) fn hold(log: &Path) -> Result<File, String> {
    let successor = successor_path(log);
    oa_sealed::refuse(&successor)?;
    if !matches!(oa_sealed::open_regular(&successor), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(format!(
            "create {}: the successor file of an earlier log is there; move it with that log",
            successor.display()
        ));
    }
    let path = lock_path(log);
    oa_sealed::refuse(&path)?;
    // seal-allow: the lock file beside an output log, after path refusal; nothing is read or written
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(format!(
            "create {}: another engine has this log",
            log.display()
        )),
        Err(TryLockError::Error(error)) => Err(format!("lock {}: {error}", path.display())),
    }
}

/// The lock of a live log as the standby that follows it sees it.
pub(crate) struct Watch {
    file: File,
    copy: PathBuf,
    gone: PathBuf,
    held: bool,
}

impl Watch {
    /// A log with no lock file is refused: nothing would say when its engine is gone.
    pub(crate) fn new(log: &Path) -> Result<Self, String> {
        let path = lock_path(log);
        let (file, _) =
            oa_sealed::open_regular(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            file,
            copy: copy_path(log),
            gone: gone_path(log),
            held: false,
        })
    }

    /// Whether the engine that wrote the log is gone. From the first yes the lock is this one's.
    pub(crate) fn engine_gone(&mut self) -> std::io::Result<bool> {
        // Looked at each time and before the lock: a copy whose keeper died is not this one's to
        // hold, and the keeper takes it again when it is started again.
        if !self.held && (!self.copy.try_exists()? || self.gone.try_exists()?) {
            self.held = match self.file.try_lock() {
                Ok(()) => true,
                Err(TryLockError::WouldBlock) => false,
                Err(TryLockError::Error(error)) => return Err(error),
            };
        }
        Ok(self.held)
    }
}

/// The lock of `log`, for a restart from it: held by the one returned for as long as it is, so no
/// engine writes the log and no other restart or standby goes on from it. A log that another went on
/// from is refused, with that log's name.
pub(crate) fn take_up(log: &Path) -> Result<Watch, String> {
    let mut held = Watch::new(log)?;
    let gone = held
        .engine_gone()
        .map_err(|error| format!("lock {}: {error}", log.display()))?;
    if !gone {
        return Err(format!("{}: another engine has this log", log.display()));
    }
    match successor(log)? {
        Some(next) => Err(format!(
            "{}: another log went on from it: {next}",
            log.display()
        )),
        None => Ok(held),
    }
}

/// The log that went on from `log`, if its name is taken. A name whose maker ended before it wrote
/// the line is taken off: the caller holds the lock of `log`.
fn successor(log: &Path) -> Result<Option<String>, String> {
    let path = successor_path(log);
    let next = went_on_to(log)?;
    if next.is_none() && path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(next)
}

/// The log that went on from `log`, as its successor name says; none while the line is not whole.
pub fn went_on_to(log: &Path) -> Result<Option<String>, String> {
    let path = successor_path(log);
    let line = match oa_sealed::read(&path) {
        Ok(line) => String::from_utf8_lossy(&line).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let named = line.strip_suffix('\n');
    let next = named.and_then(|line| line.strip_prefix("successor\t"));
    Ok(next.map(str::to_owned))
}

/// Marks the standby whose log is `own` as the one that goes on from `log`. The caller holds the lock
/// of `log`. The name is made once, so of two standbys one is refused.
pub(crate) fn succeed(log: &Path, own: &Path) -> Result<(), String> {
    let path = successor_path(log);
    let mut file = create_new(&path)?;
    writeln!(file, "successor\t{}", own.display())
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("write {}: {error}", path.display()))
}
