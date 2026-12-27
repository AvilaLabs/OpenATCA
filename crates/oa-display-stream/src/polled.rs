//! A display's connection for a program that has one thread and must never wait on its engine: the display
//! on a real screen, whose process owns the terminal and may have no other thread (`oa-display-present`).
//!
//! It keeps the rules of `docs/interface/STREAM.md` sections 4 and 7 as [`crate::serve_display`] does: a
//! connection that ends is made again every [`CONNECT_EVERY`], and of two engines the frames of one are
//! taken. The one call that can wait is the
//! connection to an engine that hangs with its list of waiting displays full. A display waits in that
//! list once, until the engine dies, so it takes thousands of displays to fill it.

use crate::codec::{read_message, write_message, Kind, ReadError, DEFAULT_MAX_MESSAGE};
use crate::display::{from_engine, Client, FromEngine, Heard, Paths, CONNECT_EVERY};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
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

/// The stream to the engine at one path.
struct Line {
    path: PathBuf,
    stream: Option<UnixStream>,
    tried: Option<Instant>,
    /// Bytes read that are not a whole message yet, and bytes not written yet.
    came: Vec<u8>,
    unsent: Vec<u8>,
}

/// A display's connection to the engine at a path, or to the engines at two.
pub struct Polled {
    position: u32,
    lines: Vec<Line>,
    /// From the first look on.
    heard: Option<Heard>,
    /// The engine whose frames were last handed on, and one to hand on after the word that it changed.
    from: Option<usize>,
    held: Option<FromEngine>,
}

impl Polled {
    pub fn new(paths: impl Into<Paths>, position: u32) -> Self {
        let line = |path| Line {
            path,
            stream: None,
            tried: None,
            came: Vec::new(),
            unsent: Vec::new(),
        };
        Self {
            position,
            lines: paths.into().0.into_iter().map(line).collect(),
            heard: None,
            from: None,
            held: None,
        }
    }

    /// Whether there is a connection to any engine.
    pub fn connected(&self) -> bool {
        self.lines.iter().any(|line| line.stream.is_some())
    }

    /// What can be read while the engine whose frames are taken has said something, for a wait on it and on
    /// the keys together.
    pub fn raw_fd(&self) -> Option<RawFd> {
        let kept = self.from.and_then(|i| self.lines.get(i));
        let any = || self.lines.iter().find_map(|line| line.stream.as_ref());
        let stream = kept.and_then(|line| line.stream.as_ref()).or_else(any);
        stream.map(AsRawFd::as_raw_fd)
    }

    /// The highest term heard from any engine; 0 before any was.
    pub fn highest_term(&self) -> u64 {
        self.heard
            .as_ref()
            .map_or(0, |heard| heard.choice.highest_term())
    }

    /// Whether two engines serve in one term, which the display states ([`crate::choose::TWO_SERVE`]).
    pub fn two_engines(&mut self, now: Instant) -> bool {
        self.heard
            .as_mut()
            .is_some_and(|heard| heard.choice.two(heard.ns(now)))
    }

    /// What has come by `now`, one thing a call; none when there is nothing yet. [`Came::Down`] is told of
    /// the engine whose frames are taken: its connection ended, or the frames are another's from here on.
    pub fn look(&mut self, now: Instant) -> Option<Came> {
        if let Some(said) = self.held.take() {
            return Some(Came::Said(said));
        }
        let heard = self
            .heard
            .get_or_insert_with(|| Heard::new(self.lines.len(), now));
        for (i, line) in self.lines.iter_mut().enumerate() {
            if line.stream.is_none() {
                if line.connect(now, self.position) {
                    heard.choice.up(i);
                    line.beat(heard, i, now);
                    return Some(Came::Up);
                }
                continue;
            }
            line.beat(heard, i, now);
            loop {
                match line.message() {
                    Ok(Some(said)) => {
                        let frame = matches!(
                            said,
                            FromEngine::ServedFrame { .. } | FromEngine::ServedNewest { .. }
                        );
                        let Some(said) = heard.said(i, said, now) else {
                            continue;
                        };
                        if frame && self.from.replace(i).is_some_and(|from| from != i) {
                            self.held = Some(said);
                            return Some(Came::Down);
                        }
                        return Some(Came::Said(said));
                    }
                    Ok(None) => break,
                    Err(_) => {
                        line.end();
                        heard.choice.down(i, heard.ns(now));
                        if self.from.is_none_or(|from| from == i) {
                            return Some(Came::Down);
                        }
                        break;
                    }
                }
            }
        }
        None
    }

    /// Sends one message, or says that there is no engine to send it to. True says that it was handed over,
    /// not that the engine has it: only its answer says that. An entry goes to the engine entries go to, and
    /// what answers a frame to the engine it came from.
    pub fn send(&mut self, kind: Kind, body: &[u8]) -> bool {
        let to = match (kind, self.heard.as_mut()) {
            (Kind::Request, Some(heard)) => heard.choice.entries(heard.ns(Instant::now())),
            _ => self.from,
        };
        let line = to.and_then(|i| self.lines.get_mut(i));
        line.is_some_and(|line| line.send(kind, body))
    }
}

impl Line {
    fn beat(&mut self, heard: &mut Heard, i: usize, now: Instant) {
        if let Some((counter, term)) = heard.choice.beat(i, heard.ns(now)) {
            let mut beat = [0; 16];
            let (first, second) = beat.split_at_mut(8);
            first.copy_from_slice(&counter.to_le_bytes());
            second.copy_from_slice(&term.to_le_bytes());
            // A stream that does not take it fails at the read that follows, or has stopped reading.
            self.send(Kind::Beat, &beat);
        }
    }

    fn send(&mut self, kind: Kind, body: &[u8]) -> bool {
        if self.stream.is_none() || self.unsent.len() > MAX_UNSENT {
            return false;
        }
        write_message(&mut self.unsent, kind, &[body]).is_ok() && self.write_on().is_ok()
    }

    fn connect(&mut self, now: Instant, position: u32) -> bool {
        let waited = |at: Instant| now.saturating_duration_since(at) >= CONNECT_EVERY;
        if !self.tried.is_none_or(waited) {
            return false;
        }
        self.tried = Some(now);
        let stream = Client::connect_served(&self.path, position).map(Client::into_stream);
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
