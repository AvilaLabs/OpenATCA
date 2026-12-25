//! The message framing: a `u32` little-endian length, a kind byte and the payload.
//!
//! `length` counts the kind byte and the payload, so it is at least 1 and at most the reader's
//! limit; a reader refuses a longer message before it reads a byte of it.

use oa_display_kit::{dif, SilenceShown};
use std::io::{self, Read, Write};

/// The bytes of a hello payload, which a display sends first.
pub const HELLO_MAGIC: [u8; 4] = *b"OADS";
/// The highest stream version this crate speaks. A display of version 1 is not sent a [`Kind::Newest`], and
/// one under 3 none of the kinds of 3, which say who serves.
pub const HELLO_VERSION: u16 = 3;
/// The version of a display that hears one engine and judges none of its frames.
pub(crate) const PLAIN_VERSION: u16 = 2;
/// The largest message a reader takes unless told another limit: the longest frame, the 20 bytes ahead of it
/// in a [`Kind::ServedFrame`], and the kind.
pub const DEFAULT_MAX_MESSAGE: usize = dif::MAX_FRAME_BYTES + 21;

/// What a message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A display's first message: `OADS`, the stream version (`u16`), the position (`u32`).
    Hello,
    /// Engine to display: a `u32` of frames skipped for this display since its last, then the
    /// encoded presentation frame.
    Frame,
    /// Display to engine: an encoded entry request.
    Request,
    /// Display to engine: an encoded presentation report.
    Report,
    /// Display to engine: the words shown for a frame refused whole (there is no report for it).
    Refused,
    /// Engine to display, for the conformance kit: make this entry as the controller would, and
    /// answer with the request. The payload is an encoded entry request.
    Drive,
    /// Engine to display, for the conformance kit: the display's monotonic clock reads this from
    /// now on. The payload is a `u64` of nanoseconds.
    Clock,
    /// Engine to display, for the conformance kit: say what the display shows of the silence rule
    /// at the clock last given. No payload.
    Ask,
    /// Display to engine: the answer to [`Kind::Ask`], see [`encode_silence`].
    Silence,
    /// Engine to display, as it connects: a `u64` of nanoseconds since the engine made its newest frame,
    /// then that frame, encoded.
    Newest,
    /// Engine to display, first after the hello and at each change: its term (`u64`) and whether it serves
    /// (`u8`).
    Standing,
    /// Display to engine, first after the hello and every 500 ms: a counter (`u64`), from 1 and always
    /// rising, and the highest term the display has heard (`u64`).
    Beat,
    /// In place of [`Kind::Frame`]: the term (`u64`) and the counter (`u64`), then as a frame.
    ServedFrame,
    /// In place of [`Kind::Newest`]: the term (`u64`), then as a newest.
    ServedNewest,
}

impl Kind {
    pub const fn byte(self) -> u8 {
        match self {
            Kind::Hello => 1,
            Kind::Frame => 2,
            Kind::Request => 3,
            Kind::Report => 4,
            Kind::Refused => 5,
            Kind::Drive => 6,
            Kind::Clock => 7,
            Kind::Ask => 8,
            Kind::Silence => 9,
            Kind::Newest => 10,
            Kind::Standing => 11,
            Kind::Beat => 12,
            Kind::ServedFrame => 13,
            Kind::ServedNewest => 14,
        }
    }

    pub const fn from_byte(b: u8) -> Option<Kind> {
        Some(match b {
            1 => Kind::Hello,
            2 => Kind::Frame,
            3 => Kind::Request,
            4 => Kind::Report,
            5 => Kind::Refused,
            6 => Kind::Drive,
            7 => Kind::Clock,
            8 => Kind::Ask,
            9 => Kind::Silence,
            10 => Kind::Newest,
            11 => Kind::Standing,
            12 => Kind::Beat,
            13 => Kind::ServedFrame,
            14 => Kind::ServedNewest,
            _ => return None,
        })
    }
}

/// Why a message could not be read.
#[derive(Debug)]
pub enum ReadError {
    /// The peer closed the stream between messages.
    Closed,
    /// A length of 0, or over the limit; nothing of the message was read.
    Length(u32),
    /// A kind byte this version does not define.
    Kind(u8),
    /// The stream failed, or ended inside a message.
    Io(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        ReadError::Io(e)
    }
}

/// Writes one message: `parts` are the payload, written one after the other. The message is put
/// together first, so it is one write.
pub fn write_message(w: &mut impl Write, kind: Kind, parts: &[&[u8]]) -> io::Result<()> {
    let payload: usize = parts.iter().map(|p| p.len()).sum();
    let len = u32::try_from(payload + 1)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "message too long"))?;
    let mut out = Vec::with_capacity(payload + 5);
    out.extend_from_slice(&len.to_le_bytes());
    out.push(kind.byte());
    for part in parts {
        out.extend_from_slice(part);
    }
    w.write_all(&out)
}

/// Reads one message of at most `max` bytes (kind and payload).
pub fn read_message(r: &mut impl Read, max: usize) -> Result<(Kind, Vec<u8>), ReadError> {
    let mut head = [0u8; 4];
    // End of stream before the first byte is a close; after it, a torn message.
    let mut got = 0;
    while got < head.len() {
        let slot = head.get_mut(got..).unwrap_or_default();
        match r.read(slot)? {
            0 if got == 0 => return Err(ReadError::Closed),
            0 => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            n => got += n,
        }
    }
    let len = u32::from_le_bytes(head);
    if len == 0 || usize::try_from(len).map_or(true, |l| l > max) {
        return Err(ReadError::Length(len));
    }
    let mut kind_byte = [0u8; 1];
    r.read_exact(&mut kind_byte)?;
    let kind_byte = kind_byte[0];
    let kind = Kind::from_byte(kind_byte).ok_or(ReadError::Kind(kind_byte))?;
    // The length is the peer's claim: room is made as the bytes arrive, so a claim alone costs nothing.
    let want = u64::from(len) - 1;
    let mut body = Vec::new();
    if (r.take(want).read_to_end(&mut body)? as u64) < want {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok((kind, body))
}

/// The bytes of a display's answer to an [`Kind::Ask`]: one byte, 0 when the display states
/// nothing; otherwise 1, then `shown` and `picture_kept` as a byte each, the age as a `u64` and the
/// count of entries not confirmed as a `u32`, little endian, 15 bytes, and, from a display that says
/// it, the count of entries not made as a `u32` after them, 19 bytes.
pub fn encode_silence(shown: Option<SilenceShown>) -> Vec<u8> {
    let Some(s) = shown else { return vec![0] };
    let mut out = vec![1, u8::from(s.shown), u8::from(s.picture_kept)];
    out.extend_from_slice(&s.age_ns.to_le_bytes());
    out.extend_from_slice(&s.entries_unanswered.to_le_bytes());
    if let Some(not_made) = s.entries_not_made {
        out.extend_from_slice(&not_made.to_le_bytes());
    }
    out
}

/// What [`encode_silence`] wrote; `None` when the bytes are not an answer (the display is then
/// read as stating nothing), `Some(None)` for an answer that states nothing.
pub fn decode_silence(bytes: &[u8]) -> Option<Option<SilenceShown>> {
    match bytes {
        [0] => Some(None),
        [1, shown, kept, rest @ ..] if *shown <= 1 && *kept <= 1 => {
            let age = <[u8; 8]>::try_from(rest.get(..8)?).ok()?;
            let entries = <[u8; 4]>::try_from(rest.get(8..12)?).ok()?;
            let not_made = match rest.get(12..)? {
                [] => None,
                more => Some(u32::from_le_bytes(<[u8; 4]>::try_from(more).ok()?)),
            };
            Some(Some(SilenceShown {
                shown: *shown == 1,
                age_ns: u64::from_le_bytes(age),
                picture_kept: *kept == 1,
                entries_unanswered: u32::from_le_bytes(entries),
                entries_not_made: not_made,
            }))
        }
        _ => None,
    }
}
