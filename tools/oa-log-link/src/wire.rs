//! What the sender and the keeper say to each other. A message is a byte that says its kind, the length
//! of its body as 4 bytes, and the body; numbers have their little end first.

use std::fmt;
use std::io::{self, Read, Write};

/// The most bytes of a file in one message.
pub const CHUNK: usize = 64 * 1024;
/// The longest body. A longer one is refused before it is read.
pub const MOST_BODY: usize = CHUNK + 512;
/// The longest file that is made whole: more than a weather file can be.
pub const MOST_WHOLE: u64 = 8 * 1024 * 1024;
/// The longest state of a session, which is made whole under a bound of its own.
pub const MOST_STATE: u64 = 256 * 1024 * 1024;

/// Which life of a log a sender has (`send::life_of`).
pub type Life = [u8; 16];

#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// The sender's first: the name of its log.
    Hello(String, Life),
    /// What the keeper has of one file: its length, and the digest of the last [`CHUNK`] bytes of one
    /// that grows.
    Have {
        name: String,
        length: u64,
        tail: [u8; 32],
    },
    /// The keeper has said all it has.
    Ready,
    /// Bytes of a file that grows, from `offset`.
    Data {
        name: String,
        offset: u64,
        bytes: Vec<u8>,
    },
    /// Bytes of a file of `total` bytes that is made whole, from `offset`.
    Whole {
        name: String,
        total: u64,
        offset: u64,
        bytes: Vec<u8>,
    },
    /// The engine is gone, and every byte it wrote has been sent.
    Gone,
    /// The sender asks what the keeper has of the log, which also says that the link is there.
    Ask,
    /// The bytes of the log the keeper has, and those it has on its disk.
    Pair { received: u64, synced: u64 },
    /// The keeper takes nothing more from this connection. With `again` the sender may try later.
    Refused { again: bool, why: String },
    /// To a keeper that has no file of the log: the number of the first it will get, and the bytes the
    /// sender's log had in its own files before that one, which count as had by the copy.
    Begin { first: u32, before: u64 },
    /// The keeper has taken a piece of a state out of the link.
    Took,
}

/// Why no message was had.
#[derive(Debug)]
pub enum Bad {
    /// The link: its end, silence or a failure.
    Link(io::Error),
    Long(u64),
    Wrong,
}

impl fmt::Display for Bad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Link(e) => write!(f, "the link: {e}"),
            Self::Long(n) => write!(f, "a message of {n} bytes, the most is {MOST_BODY}"),
            Self::Wrong => f.write_str("bytes that are no message"),
        }
    }
}

fn named(body: &mut Vec<u8>, name: &str) {
    let length = u8::try_from(name.len()).unwrap_or(u8::MAX);
    body.push(length);
    body.extend(name.bytes().take(usize::from(length)));
}

impl Message {
    fn parts(&self) -> (u8, Vec<u8>) {
        let mut body = Vec::new();
        let kind = match self {
            Self::Hello(log, life) => {
                named(&mut body, log);
                body.extend(life);
                1
            }
            Self::Have { name, length, tail } => {
                named(&mut body, name);
                body.extend(length.to_le_bytes());
                body.extend(tail);
                2
            }
            Self::Ready => 3,
            Self::Data {
                name,
                offset,
                bytes,
            } => {
                named(&mut body, name);
                body.extend(offset.to_le_bytes());
                body.extend(bytes);
                4
            }
            Self::Whole {
                name,
                total,
                offset,
                bytes,
            } => {
                named(&mut body, name);
                body.extend(total.to_le_bytes());
                body.extend(offset.to_le_bytes());
                body.extend(bytes);
                5
            }
            Self::Gone => 6,
            Self::Ask => 7,
            Self::Pair { received, synced } => {
                body.extend(received.to_le_bytes());
                body.extend(synced.to_le_bytes());
                8
            }
            Self::Refused { again, why } => {
                body.push(u8::from(*again));
                body.extend(why.bytes().take(CHUNK));
                9
            }
            Self::Begin { first, before } => {
                body.extend(first.to_le_bytes());
                body.extend(before.to_le_bytes());
                10
            }
            Self::Took => 11,
        };
        (kind, body)
    }

    /// Sends the message in one write.
    pub fn send(&self, to: &mut impl Write) -> io::Result<()> {
        let (kind, body) = self.parts();
        let length = u32::try_from(body.len()).map_err(io::Error::other)?;
        let mut whole = vec![kind];
        whole.extend(length.to_le_bytes());
        whole.extend(body);
        to.write_all(&whole)
    }

    pub fn read(from: &mut impl Read) -> Result<Self, Bad> {
        let mut head = [0; 5];
        from.read_exact(&mut head).map_err(Bad::Link)?;
        let [kind, a, b, c, d] = head;
        let length = u32::from_le_bytes([a, b, c, d]);
        let short = usize::try_from(length).ok().filter(|n| *n <= MOST_BODY);
        let mut body = vec![0; short.ok_or(Bad::Long(u64::from(length)))?];
        from.read_exact(&mut body).map_err(Bad::Link)?;
        Self::parse(kind, &body).ok_or(Bad::Wrong)
    }

    fn parse(kind: u8, mut body: &[u8]) -> Option<Self> {
        let rest = &mut body;
        let message = match kind {
            1 => Self::Hello(name(rest)?, *take(rest, 16)?.first_chunk()?),
            2 => Self::Have {
                name: name(rest)?,
                length: number(rest)?,
                tail: *take(rest, 32)?.first_chunk()?,
            },
            3 => Self::Ready,
            4 => Self::Data {
                name: name(rest)?,
                offset: number(rest)?,
                bytes: std::mem::take(rest).to_vec(),
            },
            5 => Self::Whole {
                name: name(rest)?,
                total: number(rest)?,
                offset: number(rest)?,
                bytes: std::mem::take(rest).to_vec(),
            },
            6 => Self::Gone,
            7 => Self::Ask,
            8 => Self::Pair {
                received: number(rest)?,
                synced: number(rest)?,
            },
            9 => Self::Refused {
                again: *take(rest, 1)?.first()? == 1,
                why: String::from_utf8_lossy(std::mem::take(rest)).into_owned(),
            },
            10 => Self::Begin {
                first: u32::from_le_bytes(*take(rest, 4)?.first_chunk()?),
                before: number(rest)?,
            },
            11 => Self::Took,
            _ => return None,
        };
        rest.is_empty().then_some(message)
    }
}

fn take<'a>(body: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = body.split_at_checked(n)?;
    *body = rest;
    Some(head)
}

fn number(body: &mut &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(*take(body, 8)?.first_chunk()?))
}

fn name(body: &mut &[u8]) -> Option<String> {
    let length = usize::from(*take(body, 1)?.first()?);
    String::from_utf8(take(body, length)?.to_vec()).ok()
}
