//! What a node keeps on disk and how it reads it back (shell): framed records, so a torn last
//! write or a flipped bit is found by the check of its frame, and the two files of a node.

use oa_record::Hash;

/// The bytes of one frame past its payload: an 8-byte check over the length and the payload.
const CHECK_BYTES: usize = 8;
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

/// The bytes a record of `payload` takes in a file: its length, the payload, its check.
pub fn frame(payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len())
        .unwrap_or(u32::MAX)
        .to_le_bytes();
    let mut bytes = Vec::with_capacity(payload.len() + 4 + CHECK_BYTES);
    bytes.extend_from_slice(&len);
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
    /// A short last frame: the write that was under way when the node stopped.
    Torn,
    /// A frame that is whole and does not check, a length no frame has, or whole frames after
    /// the bad one: the disk changed what was written.
    Corrupt,
}

/// The frame at `at`: its payload and its end, if it is whole and checks.
fn frame_at(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let len_bytes = bytes.get(at..at.checked_add(4)?)?;
    let mut raw = [0u8; 4];
    raw.copy_from_slice(len_bytes);
    let len = u32::from_le_bytes(raw) as usize;
    if len > MAX_PAYLOAD {
        return None;
    }
    let body_at = at + 4;
    let end = body_at.checked_add(len)?;
    let payload = bytes.get(body_at..end)?;
    let tail = bytes.get(end..end.checked_add(CHECK_BYTES)?)?;
    let mut want = [0u8; 8];
    want.copy_from_slice(tail);
    (u64::from_le_bytes(want) == check(&[len_bytes, payload]))
        .then_some((payload, end + CHECK_BYTES))
}

/// The payloads of the whole frames at the start of `bytes`, how many bytes they take, and what
/// follows them. Reading stops at the first frame that is short or does not check.
pub fn frames(bytes: &[u8]) -> (Vec<&[u8]>, usize, Tail) {
    let mut payloads = Vec::new();
    let mut at = 0usize;
    while let Some((payload, end)) = frame_at(bytes, at) {
        payloads.push(payload);
        at = end;
    }
    let tail = if at >= bytes.len() {
        Tail::Clean
    } else if (at + 1..bytes.len()).any(|later| frame_at(bytes, later).is_some()) {
        Tail::Corrupt
    } else {
        let declared = bytes.get(at..at + 4).map(|b| {
            let mut raw = [0u8; 4];
            raw.copy_from_slice(b);
            u32::from_le_bytes(raw) as usize
        });
        match declared {
            Some(len) if len <= MAX_PAYLOAD && at + 4 + len + CHECK_BYTES > bytes.len() => {
                Tail::Torn
            }
            None => Tail::Torn,
            Some(_) => Tail::Corrupt,
        }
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
