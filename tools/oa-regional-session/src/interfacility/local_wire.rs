//! The wire between two engines of one host (OA-IFC-037): each has a datagram socket of the local
//! system in one folder, named by its facility, and sends to the other's. A datagram is one frame.
//! Whoever may use the folder may speak as the neighbour, so it is its owner's alone. Nothing here
//! waits: a thread reads, and a frame the system has no room for is sent at the next cutoff.

use super::MAX_WAITING;
use oa_ifc::WIRE_MAX;
use std::collections::VecDeque;
use std::fs::{DirBuilder, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::time::Duration;

/// The folder of the sockets, in the directory the engines are given.
const FOLDER: &str = "neighbours";
const OWNER_ALONE: u32 = 0o700;
/// How often the reading thread looks whether its engine has done with it.
const READ_WAIT: Duration = Duration::from_millis(200);

// A7.2: cold struct, size guard waived; one per neighbour of a session.
pub struct LocalWire {
    out: UnixDatagram,
    to: PathBuf,
    /// The frames the system had no room for, in order.
    unsent: VecDeque<Vec<u8>>,
    arrived: Receiver<Vec<u8>>,
    done: Arc<AtomicBool>,
}

impl LocalWire {
    /// Takes the socket of `own` in `dir`. One that an engine that lives reads is refused.
    pub fn open(dir: &Path, own: [u8; 4], neighbour: [u8; 4]) -> io::Result<Self> {
        let folder = dir.join(FOLDER);
        match DirBuilder::new().mode(OWNER_ALONE).create(&folder) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            made => made?,
        }
        // The system lets a folder's owner alone set this: one another user made is refused here.
        std::fs::set_permissions(&folder, Permissions::from_mode(OWNER_ALONE))?;
        let socket = take(&path_of(&folder, own))?;
        socket.set_read_timeout(Some(READ_WAIT))?;
        let out = UnixDatagram::unbound()?;
        out.set_nonblocking(true)?;
        let (give, arrived) = sync_channel(MAX_WAITING);
        let done = Arc::new(AtomicBool::new(false));
        let ended = Arc::clone(&done);
        std::thread::Builder::new()
            .name("neighbour".to_owned())
            .spawn(move || read(&socket, &give, &ended))?;
        Ok(Self {
            out,
            to: path_of(&folder, neighbour),
            unsent: VecDeque::new(),
            arrived,
            done,
        })
    }

    /// Sends the frames after those that wait. A neighbour that is not there gets none of them: the
    /// link sends an exchange again, and is lost when nothing answers.
    pub fn send(&mut self, frames: impl Iterator<Item = Vec<u8>>) {
        self.unsent.extend(frames);
        while let Some(frame) = self.unsent.front() {
            match self.out.send_to(frame, &self.to) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                _ => self.unsent.pop_front(),
            };
        }
        let over = self.unsent.len().saturating_sub(MAX_WAITING);
        self.unsent.drain(..over);
    }

    /// The frames that have arrived, in order.
    pub fn arrived(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.arrived.try_iter()
    }
}

impl Drop for LocalWire {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

fn path_of(dir: &Path, facility: [u8; 4]) -> PathBuf {
    dir.join(format!("{}.sock", String::from_utf8_lossy(&facility)))
}

/// Binds `path`. What is there and nothing reads, a dead engine left, and it is replaced.
fn take(path: &Path) -> io::Result<UnixDatagram> {
    match UnixDatagram::bind(path) {
        Err(e) if e.kind() == ErrorKind::AddrInUse => {}
        bound => return bound,
    }
    match UnixDatagram::unbound()?.connect(path) {
        Ok(()) => return Err(refused(path, "an engine that lives reads it")),
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(path)?,
        Err(e) => return Err(e),
    }
    UnixDatagram::bind(path)
}

fn refused(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        ErrorKind::AddrInUse,
        format!("{}: not taken: {why}", path.display()),
    )
}

/// Reads until the engine has done. A datagram longer than a frame can be is none, and one past the
/// room there is lost, as on any wire.
fn read(socket: &UnixDatagram, give: &SyncSender<Vec<u8>>, done: &AtomicBool) {
    let mut buffer = [0u8; WIRE_MAX + 1];
    while !done.load(Ordering::Relaxed) {
        match socket.recv(&mut buffer) {
            Ok(len) if len <= WIRE_MAX => {
                let _ = give.try_send(buffer.get(..len).unwrap_or(&[]).to_vec());
            }
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}
