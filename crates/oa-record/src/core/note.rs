//! The checkpoint body and the signed note around it (core, pure). The text follows the C2SP
//! checkpoint format: an origin line, the tree size in decimal, the root hash in base64, then
//! extension lines. The extension lines are three, in this order: `window <number> <first>
//! <end>` (the comparison window and the log positions it covers, `first` up to but not
//! including `end`), `inputs <hash>` (the hash of the inputs consumed in the window) and
//! `state <hash>` (the hash of the picture the window ended with), the hashes in base64.
//!
//! The note is the text, a blank line, and zero or more signature lines, each `U+2014 space name
//! space base64`, the base64 carrying a four-byte key hash and the signature. This module frames
//! and parses a note and does no cryptography: it makes and checks no signature.

use crate::core::merkle::Hash;
use std::fmt;

/// Longest origin line. The origin names the node and its region, such as
/// `openatca.org/node/zau/a`; 96 bytes is the room for a facility, a region and a machine name.
pub const MAX_ORIGIN_BYTES: usize = 96;
/// Most signature lines on a note: the node's own and one countersignature from each other
/// facility node (the twenty en route centres of the contiguous states), rounded up to 32.
pub const MAX_SIGNATURES: usize = 32;
/// Longest signer name on a signature line.
const MAX_NAME_BYTES: usize = 64;
/// Longest signature payload (key hash and signature): 512 bytes holds an RSA-3072 signature
/// (384 bytes) with room, and an ECDSA P-256 one (at most 76) many times over.
const MAX_PAYLOAD_BYTES: usize = 512;
/// Longest note: the checkpoint text is under 512 bytes, each signature line is at most
/// 4 + 64 + 1 + 688 + 1 bytes of text, 32 of them make 24.3 KiB, and 32 KiB bounds it.
pub const MAX_NOTE_BYTES: usize = 32 * 1024;
/// The marker of a signature line: an em dash and a space.
const SIGNATURE_MARK: &str = "\u{2014} ";

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Why a note or a body was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: error value on the refusal path
pub struct NoteError {
    reason: &'static str,
}

impl NoteError {
    const fn new(reason: &'static str) -> Self {
        Self { reason }
    }

    /// What was wrong, as a fixed text.
    pub const fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for NoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}

impl std::error::Error for NoteError {}

/// Standard base64 with padding (RFC 4648 section 4). Not cryptography: an encoding.
pub fn base64_encode(data: &[u8]) -> String {
    let symbol = |index: u32| {
        usize::try_from(index & 63)
            .ok()
            .and_then(|i| ALPHABET.get(i))
            .map_or('=', |byte| char::from(*byte))
    };
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let first = u32::from(chunk.first().copied().unwrap_or(0));
        let second = u32::from(chunk.get(1).copied().unwrap_or(0));
        let third = u32::from(chunk.get(2).copied().unwrap_or(0));
        let word = (first << 16) | (second << 8) | third;
        out.push(symbol(word >> 18));
        out.push(symbol(word >> 12));
        out.push(if chunk.len() > 1 {
            symbol(word >> 6)
        } else {
            '='
        });
        out.push(if chunk.len() > 2 { symbol(word) } else { '=' });
    }
    out
}

fn base64_value(byte: u8) -> Option<u32> {
    let value = match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

/// Decodes canonical padded base64: a length that is a multiple of four, padding only at the end,
/// and no stray bits, so one byte string has one text.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, NoteError> {
    let bad = NoteError::new("base64 is not canonical");
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err(bad);
    }
    let groups = bytes.len() / 4;
    let mut out = Vec::with_capacity(groups * 3);
    for (index, group) in bytes.chunks(4).enumerate() {
        let last = index + 1 == groups;
        let mut word = 0u32;
        let mut pad = 0usize;
        for (position, byte) in group.iter().enumerate() {
            word <<= 6;
            if *byte == b'=' {
                if !last || position < 2 {
                    return Err(bad);
                }
                pad += 1;
            } else {
                if pad > 0 {
                    return Err(bad);
                }
                word |= base64_value(*byte).ok_or(bad)?;
            }
        }
        // The bits below the data of a padded group must be zero.
        if (pad == 1 && word & 0xc0 != 0) || (pad == 2 && word & 0xf000 != 0) {
            return Err(bad);
        }
        out.push(u8::try_from((word >> 16) & 0xff).map_err(|_| bad)?);
        if pad < 2 {
            out.push(u8::try_from((word >> 8) & 0xff).map_err(|_| bad)?);
        }
        if pad < 1 {
            out.push(u8::try_from(word & 0xff).map_err(|_| bad)?);
        }
    }
    Ok(out)
}

fn hash_from_base64(text: &str) -> Result<Hash, NoteError> {
    let bytes = base64_decode(text)?;
    Hash::try_from(bytes.as_slice()).map_err(|_| NoteError::new("a hash is not 32 bytes"))
}

/// A decimal with no sign, no leading zero and no separators, as the C2SP format writes a size.
fn parse_decimal(text: &str) -> Result<u64, NoteError> {
    let bad = NoteError::new("a number is not plain decimal");
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad);
    }
    if text.len() > 1 && text.starts_with('0') {
        return Err(bad);
    }
    text.parse::<u64>().map_err(|_| bad)
}

/// The comparison window of a checkpoint: its number (receipt time divided by the window length)
/// and the log positions it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per checkpoint
pub struct Window {
    pub number: u64,
    /// Position of the first record of the window.
    pub first: u64,
    /// Position after its last record, which is the tree size when the window closed.
    pub end: u64,
}

/// What a node signs and publishes for one window.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per window
pub struct CheckpointBody {
    pub origin: String,
    /// Tree size.
    pub size: u64,
    pub root: Hash,
    pub window: Window,
    /// The hash of the inputs consumed in the window (`window::InputHasher`).
    pub inputs: Hash,
    /// The hash of the picture at the end of the window (`window::picture_hash`).
    pub state: Hash,
}

fn origin_ok(origin: &str) -> bool {
    !origin.is_empty()
        && origin.len() <= MAX_ORIGIN_BYTES
        && origin.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

impl CheckpointBody {
    /// The checkpoint text. An origin that is empty, too long or not printable ASCII is refused.
    pub fn to_text(&self) -> Result<String, NoteError> {
        if !origin_ok(&self.origin) || self.window.end < self.window.first {
            return Err(NoteError::new("origin or window out of range"));
        }
        Ok(format!(
            "{}\n{}\n{}\nwindow {} {} {}\ninputs {}\nstate {}\n",
            self.origin,
            self.size,
            base64_encode(&self.root),
            self.window.number,
            self.window.first,
            self.window.end,
            base64_encode(&self.inputs),
            base64_encode(&self.state),
        ))
    }

    /// Reads the text back; anything but exactly the six lines of [`Self::to_text`] is refused.
    pub fn parse(text: &str) -> Result<Self, NoteError> {
        let shape = NoteError::new("checkpoint text has the wrong shape");
        let body = text.strip_suffix('\n').ok_or(shape)?;
        let mut lines = body.split('\n');
        let origin = lines.next().ok_or(shape)?;
        let size = parse_decimal(lines.next().ok_or(shape)?)?;
        let root = hash_from_base64(lines.next().ok_or(shape)?)?;
        let mut window_line = lines.next().ok_or(shape)?.split(' ');
        let inputs_line = lines.next().ok_or(shape)?;
        let state_line = lines.next().ok_or(shape)?;
        if lines.next().is_some() || !origin_ok(origin) {
            return Err(shape);
        }
        if window_line.next() != Some("window") {
            return Err(shape);
        }
        let number = parse_decimal(window_line.next().ok_or(shape)?)?;
        let first = parse_decimal(window_line.next().ok_or(shape)?)?;
        let end = parse_decimal(window_line.next().ok_or(shape)?)?;
        if window_line.next().is_some() || end < first {
            return Err(shape);
        }
        let inputs = inputs_line.strip_prefix("inputs ").ok_or(shape)?;
        let state = state_line.strip_prefix("state ").ok_or(shape)?;
        Ok(Self {
            origin: origin.to_owned(),
            size,
            root,
            window: Window { number, first, end },
            inputs: hash_from_base64(inputs)?,
            state: hash_from_base64(state)?,
        })
    }
}

/// One signature line: the signer's name and the base64 payload, a four-byte key hash followed
/// by the signature, kept as bytes here.
// A7.2: cold struct, size guard waived: a few per note
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureLine {
    pub name: String,
    pub payload: Vec<u8>,
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b'+')
}

/// A note: text and its signature lines. An unsigned note has none.
// A7.2: cold struct, size guard waived: one per checkpoint
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub signatures: Vec<SignatureLine>,
}

impl Note {
    /// The note as text: the text, a blank line, then one line for each signature.
    pub fn to_text(&self) -> Result<String, NoteError> {
        let too_big = NoteError::new("note over its limits");
        if self.signatures.len() > MAX_SIGNATURES || !self.text.ends_with('\n') {
            return Err(too_big);
        }
        let mut out = String::with_capacity(self.text.len() + 1);
        out.push_str(&self.text);
        out.push('\n');
        for line in &self.signatures {
            if !name_ok(&line.name) || line.payload.len() > MAX_PAYLOAD_BYTES {
                return Err(too_big);
            }
            out.push_str(SIGNATURE_MARK);
            out.push_str(&line.name);
            out.push(' ');
            out.push_str(&base64_encode(&line.payload));
            out.push('\n');
        }
        if out.len() > MAX_NOTE_BYTES {
            return Err(too_big);
        }
        Ok(out)
    }

    /// Splits a note into its text and signature lines; the text must end with a newline and be
    /// followed by a blank line.
    pub fn parse(text: &str) -> Result<Self, NoteError> {
        let shape = NoteError::new("note has the wrong shape");
        if text.len() > MAX_NOTE_BYTES {
            return Err(NoteError::new("note over its limits"));
        }
        let split = text.find("\n\n").ok_or(shape)?;
        let (body, rest) = text.split_at(split + 1);
        let rest = rest.strip_prefix('\n').ok_or(shape)?;
        let mut signatures = Vec::new();
        if !rest.is_empty() {
            let rest = rest.strip_suffix('\n').ok_or(shape)?;
            for line in rest.split('\n') {
                let line = line.strip_prefix(SIGNATURE_MARK).ok_or(shape)?;
                let (name, payload) = line.split_once(' ').ok_or(shape)?;
                if !name_ok(name) || signatures.len() >= MAX_SIGNATURES {
                    return Err(shape);
                }
                let payload = base64_decode(payload)?;
                if payload.is_empty() || payload.len() > MAX_PAYLOAD_BYTES {
                    return Err(shape);
                }
                signatures.push(SignatureLine {
                    name: name.to_owned(),
                    payload,
                });
            }
        }
        Ok(Self {
            text: body.to_owned(),
            signatures,
        })
    }
}
