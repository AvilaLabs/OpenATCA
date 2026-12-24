//! The folder a node keeps its files in (shell):
//!
//! - `identity`: the network, the member and the first window. Written last, so a folder that has one
//!   had its log. One that is not this node's refuses the start.
//! - `log` and `marks`: what the state machine wrote.
//! - `checkpoints.txt`: the checkpoints the node would tell its peers, one on a line, for people.
//! - `lock`: held by the program that runs the node.
//! - `peer-N.sock`: where peer N connects, when the node listens for it (`link`).

use crate::disk::{Files, Tail};
use oa_sealed::Sealed;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// The longest log a node is started from. A start reads it whole: about seven hours at the excerpt's
/// traffic with four members.
pub const MAX_LOG_BYTES: u64 = 1 << 30;

/// A folder that was opened, and what its files held.
// A7.2: cold struct, size guard waived: one per process
pub struct Folder {
    pub files: Files,
    pub log: Vec<u8>,
    pub marks: Vec<u8>,
    pub lines: String,
    /// The folder was made now: the node has no past.
    pub fresh: bool,
}

/// Opens the folder of the node that `identity` says, or makes it.
pub fn open(dir: &Path, identity: &str) -> Result<Folder, String> {
    let at = |e: io::Error| format!("{}: {e}", dir.display());
    oa_sealed::refuse(dir)?;
    match DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(at(e)),
        _ => {}
    }
    // Whoever can open the folder can open its sockets, and speak on them for any member.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(at)?;
    let lock = file(dir, "lock", true).map_err(at)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(format!("{}: another program runs this node", dir.display()))
        }
        Err(TryLockError::Error(e)) => return Err(at(e)),
    }
    let fresh = match oa_sealed::read_to_string(dir.join("identity")) {
        Ok(held) if held == identity => false,
        Ok(held) => {
            return Err(format!(
                "{}: the files are of another node:\n{held}and the settings are of:\n{identity}",
                dir.display()
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => return Err(at(e)),
    };
    let missing = |e: io::Error| {
        format!(
            "{}: the node's log or marks cannot be opened ({e}). A member that lost its log must not join again under its number",
            dir.display()
        )
    };
    let (log, log_bytes) = tail(dir, "log", fresh).map_err(missing)?;
    let (marks, mark_bytes) = tail(dir, "marks", fresh).map_err(missing)?;
    let (mut lines, line_bytes) = tail(dir, "checkpoints.txt", true).map_err(at)?;
    if fresh {
        if !log_bytes.is_empty() || !mark_bytes.is_empty() {
            return Err(format!(
                "{}: holds a log and does not say whose it is",
                dir.display()
            ));
        }
        name(dir, identity).map_err(at)?;
    }
    // The last line may have been cut short; whole ones are kept.
    let mut held = String::from_utf8_lossy(&line_bytes).into_owned();
    held.truncate(held.rfind('\n').map_or(0, |end| end + 1));
    lines.len = held.len() as u64;
    lines.file.set_len(lines.len).map_err(at)?;
    Ok(Folder {
        files: Files {
            log,
            marks,
            lines,
            lock,
            held: Vec::new(),
        },
        log: log_bytes,
        marks: mark_bytes,
        lines: held,
        fresh,
    })
}

fn file(dir: &Path, name: &str, make: bool) -> io::Result<File> {
    let path = dir.join(name);
    oa_sealed::refuse_io(&path)?;
    // seal-allow: the node's own file, refused above by name and checked again below as what was opened
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(make).mode(0o600);
    let file = options.open(&path)?;
    Sealed::production().verify_open(&path, &file)?;
    Ok(file)
}

/// A file with what it holds, refused when it is too long to be read whole.
fn tail(dir: &Path, name: &str, make: bool) -> io::Result<(Tail, Vec<u8>)> {
    let mut file = file(dir, name, make)?;
    let len = file.metadata()?.len();
    if len > MAX_LOG_BYTES {
        let text = format!("{name} has {len} bytes, and a start reads {MAX_LOG_BYTES} at most");
        return Err(io::Error::other(text));
    }
    let mut bytes = Vec::new();
    (&mut file).take(MAX_LOG_BYTES).read_to_end(&mut bytes)?;
    let len = bytes.len() as u64;
    Ok((Tail { file, len }, bytes))
}

/// Says whose the folder is, once its files are on the disk.
fn name(dir: &Path, identity: &str) -> io::Result<()> {
    let folder = oa_sealed::open(dir)?;
    folder.sync_all()?;
    let part = dir.join("identity.part");
    let mut file = File::create(&part)?;
    file.write_all(identity.as_bytes())?;
    file.sync_all()?;
    fs::rename(&part, dir.join("identity"))?;
    folder.sync_all()
}
