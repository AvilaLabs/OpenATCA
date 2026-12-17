//! The display's end of the stream, and the engine-side stand-in that lets the conformance kit
//! test a display through it.
//!
//! For each frame a display sends the entry requests it made, oldest first, and then one closing
//! message: its report, or the words of a refusal. The engine side of the kit reads up to the
//! closing message, so a reply is whole.

use crate::codec::{
    read_message, write_message, Kind, ReadError, DEFAULT_MAX_MESSAGE, HELLO_MAGIC, HELLO_VERSION,
};
use crate::server::{IncomingKind, Server};
use oa_display_kit::{dif, DisplayUnderTest, Reply};
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// A display connected to an engine's socket.
pub struct Client {
    stream: UnixStream,
}

/// One message from the engine.
#[derive(Debug, PartialEq, Eq)]
pub enum FromEngine {
    /// A frame, and how many frames the engine dropped for this display since the last it sent.
    Frame { skipped: u32, frame: Vec<u8> },
    /// An entry to make, as an encoded request (the conformance kit's).
    Drive(Vec<u8>),
}

impl Client {
    /// Connects to the socket at `path` as the display at `position` and says hello.
    pub fn connect(path: &Path, position: u32) -> io::Result<Client> {
        let mut stream = UnixStream::connect(path)?;
        write_message(
            &mut stream,
            Kind::Hello,
            &[
                &HELLO_MAGIC,
                &HELLO_VERSION.to_le_bytes(),
                &position.to_le_bytes(),
            ],
        )?;
        Ok(Client { stream })
    }

    /// A second handle on the same stream, for a thread that writes while another reads.
    pub fn try_clone(&self) -> io::Result<Client> {
        Ok(Client {
            stream: self.stream.try_clone()?,
        })
    }

    /// Waits for the engine's next message; `None` when the engine closed the stream.
    pub fn receive(&mut self) -> io::Result<Option<FromEngine>> {
        loop {
            match read_message(&mut self.stream, DEFAULT_MAX_MESSAGE) {
                Ok((Kind::Frame, body)) => {
                    let skipped = body
                        .get(..4)
                        .and_then(|b| <[u8; 4]>::try_from(b).ok())
                        .map(u32::from_le_bytes)
                        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
                    return Ok(Some(FromEngine::Frame {
                        skipped,
                        frame: body.get(4..).unwrap_or_default().to_vec(),
                    }));
                }
                Ok((Kind::Drive, body)) => return Ok(Some(FromEngine::Drive(body))),
                // The engine sends nothing else; a message of another kind is passed over.
                Ok(_) => {}
                Err(ReadError::Closed) => return Ok(None),
                Err(ReadError::Io(e)) => return Err(e),
                Err(ReadError::Length(_) | ReadError::Kind(_)) => {
                    return Err(io::Error::from(io::ErrorKind::InvalidData))
                }
            }
        }
    }

    pub fn send_request(&mut self, request: &[u8]) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Request, &[request])
    }

    pub fn send_report(&mut self, report: &[u8]) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Report, &[report])
    }

    pub fn send_refused(&mut self, words: &str) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Refused, &[words.as_bytes()])
    }

    /// Answers a frame as the kit's trait gives it: the entries, then the report or the refusal.
    pub fn send_reply(&mut self, reply: &Reply) -> io::Result<()> {
        for entry in &reply.entries {
            self.send_request(entry)?;
        }
        match (&reply.refused, &reply.report) {
            (Some(words), _) => self.send_refused(words),
            (None, Some(report)) => self.send_report(report),
            // A frame answered with neither is a refusal with no words.
            (None, None) => self.send_refused(""),
        }
    }
}

/// Runs `display` against the engine at `path` until the engine closes the stream: each frame is
/// presented and answered, each entry the engine drives is made and its request sent. Returns the
/// number of frames presented.
pub fn serve_display(
    path: &Path,
    position: u32,
    display: &mut impl DisplayUnderTest,
) -> io::Result<u64> {
    let mut client = Client::connect(path, position)?;
    let mut presented = 0u64;
    while let Some(message) = client.receive()? {
        match message {
            FromEngine::Frame { frame, .. } => {
                client.send_reply(&display.present(&frame))?;
                presented += 1;
            }
            FromEngine::Drive(bytes) => match dif::decode_request(&bytes) {
                Ok(entry) => match display.enter(&entry) {
                    Some(request) => client.send_request(&request)?,
                    None => client.send_refused("")?,
                },
                Err(e) => client.send_refused(e.reason())?,
            },
        }
    }
    Ok(presented)
}

/// How long [`StreamDisplay`] waits for a display before it gives the kit nothing.
const REPLY_WAIT: Duration = Duration::from_secs(10);

/// A display on a [`Server`], as the kit's [`DisplayUnderTest`]: the frame goes out on the
/// stream, and the reply is what the display sends back. The checks do not change, so the kit's
/// verdicts through the stream are those of the display in process.
pub struct StreamDisplay<'a> {
    server: &'a Server,
    display: u64,
    held: Vec<crate::server::Incoming>,
}

impl<'a> StreamDisplay<'a> {
    /// The kit's view of the display with id `display` on `server`.
    pub fn new(server: &'a Server, display: u64) -> Self {
        Self {
            server,
            display,
            held: Vec::new(),
        }
    }

    /// Waits for the display's next message of this display's, or `None` at the deadline or when
    /// the display is gone.
    fn next_message(&mut self, deadline: Instant) -> Option<(IncomingKind, Vec<u8>)> {
        loop {
            self.server.take_incoming(&mut self.held);
            if let Some(at) = self.held.iter().position(|m| m.display == self.display) {
                let m = self.held.remove(at);
                return match m.kind {
                    IncomingKind::Disconnected => None,
                    kind => Some((kind, m.bytes)),
                };
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

impl DisplayUnderTest for StreamDisplay<'_> {
    fn present(&mut self, frame: &[u8]) -> Reply {
        let mut reply = Reply::default();
        self.server.publish(frame);
        let deadline = Instant::now() + REPLY_WAIT;
        while let Some((kind, bytes)) = self.next_message(deadline) {
            match kind {
                IncomingKind::Request => reply.entries.push(bytes),
                IncomingKind::Report => {
                    reply.report = Some(bytes);
                    break;
                }
                IncomingKind::Refused => {
                    reply.refused = Some(String::from_utf8_lossy(&bytes).into_owned());
                    break;
                }
                IncomingKind::Connected | IncomingKind::Disconnected => {}
            }
        }
        reply
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        dif::encode_request(entry, &mut bytes).ok()?;
        if !self.server.drive(self.display, &bytes) {
            return None;
        }
        let deadline = Instant::now() + REPLY_WAIT;
        match self.next_message(deadline)? {
            (IncomingKind::Request, request) => Some(request),
            _ => None,
        }
    }
}
