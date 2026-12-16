//! The text of the interface: printable ASCII in a fixed buffer, so a frame is built and read
//! without allocating a string for each line.

use core::fmt;

/// Longest text a frame carries, bytes. A longer text is cut at the assembler, which counts the
/// cut; the wire never holds one.
pub const TEXT_MAX: usize = 192;

/// One text: 0x20 to 0x7E only, at most [`TEXT_MAX`] bytes.
// A7.2: cold struct, size guard waived (a frame holds a bounded number, reserved at start).
#[derive(Clone, Copy)]
pub struct Text {
    len: u8,
    bytes: [u8; TEXT_MAX],
}

impl Default for Text {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Text {
    /// No text.
    pub const EMPTY: Text = Text {
        len: 0,
        bytes: [0; TEXT_MAX],
    };

    /// `text`, cut at [`TEXT_MAX`] bytes, with a byte outside 0x20 to 0x7E written as `?`; and
    /// whether it was cut.
    pub fn from_str_clipped(text: &str) -> (Text, bool) {
        let mut out = Text::EMPTY;
        let clipped = out.set(text);
        (out, clipped)
    }

    /// Replaces the text with `text` (see [`Text::from_str_clipped`]); true when it was cut.
    pub fn set(&mut self, text: &str) -> bool {
        let mut n = 0usize;
        for (dst, src) in self.bytes.iter_mut().zip(text.bytes()) {
            *dst = if (0x20..=0x7E).contains(&src) {
                src
            } else {
                b'?'
            };
            n += 1;
        }
        self.len = u8::try_from(n).unwrap_or(u8::MAX);
        text.len() > n
    }

    /// The text of a wire field, or `None` when it is too long or holds a byte outside 0x20 to
    /// 0x7E.
    pub fn from_wire(bytes: &[u8]) -> Option<Text> {
        if bytes.len() > TEXT_MAX || !bytes.iter().all(|b| (0x20..=0x7E).contains(b)) {
            return None;
        }
        let mut out = Text::EMPTY;
        for (dst, src) in out.bytes.iter_mut().zip(bytes) {
            *dst = *src;
        }
        out.len = u8::try_from(bytes.len()).ok()?;
        Some(out)
    }

    /// The bytes of the text.
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }

    /// Bytes in the text.
    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    /// True for no text.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for Text {}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl Text {
    /// Empties the text.
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

/// Writing appends, as [`Text::set`] writes (a byte outside 0x20 to 0x7E becomes `?`). A write
/// that does not fit is cut at [`TEXT_MAX`] and answers an error, so a caller that formats into a
/// text learns that it was cut.
impl fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut at = usize::from(self.len);
        for src in s.bytes() {
            let Some(dst) = self.bytes.get_mut(at) else {
                self.len = u8::try_from(at).unwrap_or(u8::MAX);
                return Err(fmt::Error);
            };
            *dst = if (0x20..=0x7E).contains(&src) {
                src
            } else {
                b'?'
            };
            at += 1;
        }
        self.len = u8::try_from(at).unwrap_or(u8::MAX);
        Ok(())
    }
}
