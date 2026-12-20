//! What a node keeps on disk and how it reads it back (shell): framed records, so a torn last
//! write or a flipped bit is found by the check of its frame, and the two files of a node.

use oa_record::Hash;

/// The bytes of one frame before its payload: the length and a 4-byte check of that length alone.
const HEADER_BYTES: usize = 8;
/// The bytes of one frame past its payload: an 8-byte check over the length and the payload.
const CHECK_BYTES: usize = 8;
/// What a frame takes besides its payload.
pub const FRAME_OVERHEAD: usize = HEADER_BYTES + CHECK_BYTES;
/// The largest payload a frame may declare (a flipped length bit must not ask for the world).
const MAX_PAYLOAD: usize = 1 << 24;

/// A 64-bit FNV-1a over `parts`. It detects the faults of a disk (a torn write, a flipped bit);
/// it is not a defence against anyone.
fn check(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in *part {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// The check of a frame's length, which stands before the payload so that a flipped length is
/// told from a frame that was cut short.
fn header_check(len: &[u8; 4]) -> [u8; 4] {
    let wide = check(&[b"openatca.node.sim.frame\0", len]);
    let folded =
        u32::try_from(wide & 0xffff_ffff).unwrap_or(0) ^ u32::try_from(wide >> 32).unwrap_or(0);
    folded.to_le_bytes()
}

/// The bytes a record of `payload` takes in a file: its length, the check of its length, the
/// payload, the check of both.
pub fn frame(payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len())
        .unwrap_or(u32::MAX)
        .to_le_bytes();
    let mut bytes = Vec::with_capacity(payload.len() + FRAME_OVERHEAD);
    bytes.extend_from_slice(&len);
    bytes.extend_from_slice(&header_check(&len));
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&check(&[&len, payload]).to_le_bytes());
    bytes
}

/// What follows the whole frames at the start of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per file read
pub enum Tail {
    /// Nothing.
    Clean,
    /// A short last frame (a header or a body cut short): the write that was under way when the
    /// node stopped.
    Torn,
    /// A header that does not check, a frame that is whole and does not check, or whole frames
    /// after the bad one: the disk changed what was written.
    Corrupt,
}

/// What the bytes at one place are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per frame read
enum Read {
    /// A whole frame: where its payload ends and where it ends.
    Whole(usize, usize),
    Torn,
    Corrupt,
}

fn read_at(bytes: &[u8], at: usize) -> Read {
    let Some(header) = at.checked_add(HEADER_BYTES).and_then(|e| bytes.get(at..e)) else {
        return Read::Torn;
    };
    let mut len_bytes = [0u8; 4];
    len_bytes.copy_from_slice(header.get(..4).unwrap_or(&[0; 4]));
    if header.get(4..8) != Some(&header_check(&len_bytes)[..]) {
        return Read::Corrupt;
    }
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > MAX_PAYLOAD {
        return Read::Corrupt;
    }
    let body_at = at + HEADER_BYTES;
    let end = body_at + len;
    let (Some(payload), Some(tail)) = (
        bytes.get(body_at..end),
        end.checked_add(CHECK_BYTES).and_then(|e| bytes.get(end..e)),
    ) else {
        return Read::Torn;
    };
    let mut want = [0u8; 8];
    want.copy_from_slice(tail);
    if u64::from_le_bytes(want) == check(&[&len_bytes, payload]) {
        Read::Whole(end, end + CHECK_BYTES)
    } else {
        Read::Corrupt
    }
}

/// The payloads of the whole frames at the start of `bytes`, how many bytes they take, and what
/// follows them. Reading stops at the first frame that is short or does not check.
pub fn frames(bytes: &[u8]) -> (Vec<&[u8]>, usize, Tail) {
    let mut payloads = Vec::new();
    let mut at = 0usize;
    let mut stopped = Read::Torn;
    while at < bytes.len() {
        match read_at(bytes, at) {
            Read::Whole(payload_end, end) => {
                if let Some(payload) = bytes.get(at + HEADER_BYTES..payload_end) {
                    payloads.push(payload);
                }
                at = end;
            }
            other => {
                stopped = other;
                break;
            }
        }
    }
    let tail = if at >= bytes.len() {
        Tail::Clean
    } else if stopped == Read::Corrupt
        || (at + 1..bytes.len()).any(|later| matches!(read_at(bytes, later), Read::Whole(..)))
    {
        Tail::Corrupt
    } else {
        Tail::Torn
    };
    (payloads, at, tail)
}

/// Builds a payload of little-endian integers and byte strings.
#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.0.push(value);
        self
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn hash(&mut self, value: &Hash) -> &mut Self {
        self.0.extend_from_slice(value);
        self
    }

    /// A length-prefixed byte string.
    pub fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.u32(u32::try_from(value.len()).unwrap_or(u32::MAX));
        self.0.extend_from_slice(value);
        self
    }
}

/// Reads what [`Writer`] wrote; every read of more than is left is `None`.
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let head = self.0.get(..n)?;
        self.0 = self.0.get(n..)?;
        Some(head)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    pub fn u32(&mut self) -> Option<u32> {
        let mut raw = [0u8; 4];
        raw.copy_from_slice(self.take(4)?);
        Some(u32::from_le_bytes(raw))
    }

    pub fn u64(&mut self) -> Option<u64> {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(self.take(8)?);
        Some(u64::from_le_bytes(raw))
    }

    pub fn hash(&mut self) -> Option<Hash> {
        let mut raw = [0u8; 32];
        raw.copy_from_slice(self.take(32)?);
        Some(raw)
    }

    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// Whether every byte has been read.
    pub fn done(&self) -> bool {
        self.0.is_empty()
    }
}
