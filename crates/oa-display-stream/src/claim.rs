//! The path of the engine's socket: a new engine takes over the one a dead engine left, and never
//! the one of an engine that lives.

use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

/// How long a socket may take to answer. One that has not by then belongs to an engine that hangs,
/// with more displays waiting than its queue holds, and is not taken.
const ANSWER_WAIT: Duration = Duration::from_secs(1);

/// Listens at `path`, readable and writable by the owner alone. A socket nothing answers at is
/// replaced in one step, so a display that connects finds the old one or the new one and never no
/// path. A socket something answers at, and a file that is no socket, are refused and left as they are.
pub(crate) fn listen(path: &Path) -> io::Result<UnixListener> {
    // seal-allow: lstat of the engine's own socket path, for what is there; opens and reads nothing
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(found) if !found.file_type().is_socket() => {
            return Err(refused(path, "a file that is not a socket is there"));
        }
        Ok(_) if answers(path)? => {
            return Err(refused(path, "an engine that lives answers there"));
        }
        Ok(_) => {}
    }
    // THE LOCK'S CHECK GOES HERE (row w5-04, standby piece 2): until the engine holds its session's
    // lock, two engines that start at one instant can both find the path free, and the later one has it.
    let mut own = path.as_os_str().to_owned();
    own.push(format!(".{}", std::process::id()));
    let own = PathBuf::from(own);
    match std::fs::remove_file(&own) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(&own)?;
    let placed = std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&own, path));
    if let Err(e) = placed {
        let _ = std::fs::remove_file(&own);
        return Err(e);
    }
    Ok(listener)
}

fn refused(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        ErrorKind::AddrInUse,
        format!("{}: not taken: {why}", path.display()),
    )
}

/// Whether anything listens at the socket `path`. The system refuses the connection when no process
/// does. A connection waits while the listener's queue is full, so it is made on a thread of its own.
fn answers(path: &Path) -> io::Result<bool> {
    let (tell, told) = channel();
    let to = path.to_owned();
    std::thread::spawn(move || {
        let _ = tell.send(UnixStream::connect(to).map(drop));
    });
    match told.recv_timeout(ANSWER_WAIT) {
        Ok(Ok(())) | Err(_) => Ok(true),
        Ok(Err(e)) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
            Ok(false)
        }
        Ok(Err(e)) => Err(e),
    }
}
