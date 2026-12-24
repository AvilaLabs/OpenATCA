//! A display's connection for a program that has one thread and must never wait on its engine: the display
//! on a real screen, whose process owns the terminal and may have no other thread (`oa-display-present`).
//!
//! It keeps the rule of `docs/interface/STREAM.md` section 4 as [`crate::serve_display`] does: a
//! connection that ends is made again every [`CONNECT_EVERY`]. The one call that can wait is the
//! connection to an engine that hangs with its list of waiting displays full. A display waits in that
//! list once, until the engine dies, so it takes thousands of displays to fill it.

use crate::codec::{read_message, write_message, Kind, ReadError, DEFAULT_MAX_MESSAGE};
use crate::display::{from_engine, Client, FromEngine, CONNECT_EVERY};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// What waits to be written at most: an engine that does not take so much has stopped reading, and the
/// connection is made again.
const MAX_UNSENT: usize = 1024 * 1024;

/// What a look at the connection found.
#[derive(Debug, PartialEq, Eq)]
pub enum Came {
    /// The display is connected, for the first time or again.
    Up,
    Said(FromEngine),
    /// The connection ended.
    Down,
}

/// A display's connection to the engine at a path.
pub struct Polled {
    path: PathBuf,
    position: u32,
    stream: Option<UnixStream>,
    tried: Option<Instant>,
    /// Bytes read that are not a whole message yet, and bytes not written yet.
    came: Vec<u8>,
    unsent: Vec<u8>,
}

impl Polled {
    pub fn new(path: &Path, position: u32) -> Self {
        Self {
            path: path.to_owned(),
            position,
            stream: None,
            tried: None,
            came: Vec::new(),
            unsent: Vec::new(),
        }
    }

    pub fn connected(&self) -> bool {
        self.stream.is_some()
    }

    /// What can be read while the engine has said something, for a wait on it and on the keys together.
    pub fn raw_fd(&self) -> Option<RawFd> {
        self.stream.as_ref().map(AsRawFd::as_raw_fd)
    }

    /// What has come by `now`, one thing a call; none when there is nothing yet.
    pub fn look(&mut self, now: Instant) -> Option<Came> {
        if self.stream.is_none() {
            return self.connect(now).then_some(Came::Up);
        }
        match self.message() {
            Ok(said) => said.map(Came::Said),
            Err(_) => {
                self.end();
                Some(Came::Down)
            }
        }
    }

    /// Sends one message, or says that there is no engine to send it to. True says that it was handed over,
    /// not that the engine has it: only its answer says that.
    pub fn send(&mut self, kind: Kind, body: &[u8]) -> bool {
        if self.stream.is_none() || self.unsent.len() > MAX_UNSENT {
            return false;
        }
        write_message(&mut self.unsent, kind, &[body]).is_ok() && self.write_on().is_ok()
    }

    fn connect(&mut self, now: Instant) -> bool {
        let waited = |at: Instant| now.saturating_duration_since(at) >= CONNECT_EVERY;
        if !self.tried.is_none_or(waited) {
            return false;
        }
        self.tried = Some(now);
        let stream = Client::connect(&self.path, self.position).map(Client::into_stream);
        self.stream = stream
            .ok()
            .filter(|stream| stream.set_nonblocking(true).is_ok());
        self.stream.is_some()
    }

    fn end(&mut self) {
        self.stream = None;
        self.came.clear();
        self.unsent.clear();
    }

    /// The next whole message, once its last byte is there.
    fn message(&mut self) -> io::Result<Option<FromEngine>> {
        self.write_on()?;
        loop {
            if let Some(whole) = self.whole()? {
                let mut bytes = self.came.get(..whole).unwrap_or_default();
                let read = read_message(&mut bytes, DEFAULT_MAX_MESSAGE);
                self.came.drain(..whole);
                let (kind, body) = read.map_err(|why| match why {
                    ReadError::Io(error) => error,
                    _ => io::Error::from(io::ErrorKind::InvalidData),
                })?;
                match from_engine(kind, body)? {
                    Some(said) => return Ok(Some(said)),
                    // The engine sends nothing else; a message of another kind is passed over.
                    None => continue,
                }
            }
            if !self.read_on()? {
                return Ok(None);
            }
        }
    }

    /// The length of the first message, with its own four bytes, when all of it has come.
    fn whole(&self) -> io::Result<Option<usize>> {
        let Some(length) = self.came.first_chunk::<4>() else {
            return Ok(None);
        };
        let length = usize::try_from(u32::from_le_bytes(*length)).unwrap_or(usize::MAX);
        if length > DEFAULT_MAX_MESSAGE {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let whole = length + 4;
        Ok((self.came.len() >= whole).then_some(whole))
    }

    /// Reads what is there; false when nothing is.
    fn read_on(&mut self) -> io::Result<bool> {
        let stream = self.stream.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        let mut part = [0; 65_536];
        match stream.read(&mut part) {
            Ok(0) => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(n) => {
                self.came
                    .extend_from_slice(part.get(..n).unwrap_or_default());
                Ok(true)
            }
            Err(why) if waits(&why) => Ok(false),
            Err(why) => Err(why),
        }
    }

    /// Writes what waits, as far as the engine takes it now.
    fn write_on(&mut self) -> io::Result<()> {
        let stream = self.stream.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        while !self.unsent.is_empty() {
            match stream.write(&self.unsent) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(n) => {
                    self.unsent.drain(..n);
                }
                Err(why) if waits(&why) => break,
                Err(why) => return Err(why),
            }
        }
        if self.unsent.len() > MAX_UNSENT {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        Ok(())
    }
}

fn waits(why: &io::Error) -> bool {
    matches!(
        why.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}
