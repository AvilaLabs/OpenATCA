//! The entry line of the message composition area (**core**, B1, B2): the characters typed and not yet entered, a cursor,
//! overstrike or insert, and the last line entered, which a recall key puts back (OA-UI-029, OA-UI-030). The vNAS ERAM
//! emulation names the keys (community): overstrike is the default, Insert toggles it, and Ctrl+R recalls the last
//! command. The line holds ASCII only and never more than [`ENTRY_BYTES`] bytes. Nothing here reads a clock or a file, and
//! a line typed here is the same line the console reads, so an entry made by this line, by a recall or by a flyout is
//! byte for byte the one a keyboard would have made.

extern crate alloc;
use alloc::string::String;

/// The most bytes the entry line holds.
pub const ENTRY_BYTES: usize = 96;

/// The line, its cursor and the last line entered.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per console.
pub struct EntryLine {
    buf: [u8; ENTRY_BYTES],
    len: usize,
    cursor: usize,
    overstrike: bool,
    last: [u8; ENTRY_BYTES],
    last_len: usize,
}

/// Why a character was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The line holds [`ENTRY_BYTES`] bytes and the character would add one (insert, or overstrike at the end).
    Full,
    /// Only printable ASCII is taken.
    NotAscii,
}

impl Default for EntryLine {
    fn default() -> Self {
        Self::new()
    }
}

impl EntryLine {
    /// An empty line in overstrike mode, with nothing to recall.
    pub const fn new() -> Self {
        Self {
            buf: [0; ENTRY_BYTES],
            len: 0,
            cursor: 0,
            overstrike: true,
            last: [0; ENTRY_BYTES],
            last_len: 0,
        }
    }

    /// The characters of the line.
    pub fn text(&self) -> &str {
        core::str::from_utf8(self.buf.get(..self.len).unwrap_or_default()).unwrap_or("")
    }

    /// How many characters the line holds.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the line is empty.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where the next character goes, 0 to the length.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether a typed character replaces the one under the cursor (the default) and not pushes it right.
    pub const fn overstrike(&self) -> bool {
        self.overstrike
    }

    /// The last line entered, or empty.
    pub fn last(&self) -> &str {
        core::str::from_utf8(self.last.get(..self.last_len).unwrap_or_default()).unwrap_or("")
    }

    /// Insert and overstrike trade places.
    pub fn toggle_mode(&mut self) {
        self.overstrike = !self.overstrike;
    }

    /// Types one printable ASCII character at the cursor: in overstrike it replaces the character there (at the end of
    /// the line it adds one), in insert it pushes the rest of the line right. The cursor moves past it.
    pub fn type_char(&mut self, ch: u8) -> Result<(), Refused> {
        if !(0x20..0x7f).contains(&ch) {
            return Err(Refused::NotAscii);
        }
        if self.overstrike && self.cursor < self.len {
            if let Some(slot) = self.buf.get_mut(self.cursor) {
                *slot = ch;
            }
            self.cursor += 1;
            return Ok(());
        }
        if self.len >= ENTRY_BYTES {
            return Err(Refused::Full);
        }
        // The tail moves one place right, from the end, to open the place the character takes.
        for at in (self.cursor..self.len).rev() {
            if let Some(&moved) = self.buf.get(at) {
                if let Some(slot) = self.buf.get_mut(at + 1) {
                    *slot = moved;
                }
            }
        }
        if let Some(slot) = self.buf.get_mut(self.cursor) {
            *slot = ch;
        }
        self.len += 1;
        self.cursor += 1;
        Ok(())
    }

    /// Takes off the character before the cursor and closes the gap. Nothing before the cursor, nothing done.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        for at in self.cursor..self.len {
            if let Some(&moved) = self.buf.get(at) {
                if let Some(slot) = self.buf.get_mut(at - 1) {
                    *slot = moved;
                }
            }
        }
        self.len -= 1;
        self.cursor -= 1;
        if let Some(slot) = self.buf.get_mut(self.len) {
            *slot = 0;
        }
    }

    /// The cursor one place left, or right; it stays within the line.
    pub fn move_cursor(&mut self, right: bool) {
        self.cursor = if right {
            (self.cursor + 1).min(self.len)
        } else {
            self.cursor.saturating_sub(1)
        };
    }

    /// The cursor to the end of the line.
    pub fn cursor_to_end(&mut self) {
        self.cursor = self.len;
    }

    /// Empties the line. The line to recall is kept.
    pub fn clear(&mut self) {
        self.buf.fill(0);
        self.len = 0;
        self.cursor = 0;
    }

    /// Replaces the line with `text`, the cursor at its end. A line that is not printable ASCII or is too long is refused
    /// and the line is as it was.
    pub fn set(&mut self, text: &str) -> Result<(), Refused> {
        if !text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            return Err(Refused::NotAscii);
        }
        if text.len() > ENTRY_BYTES {
            return Err(Refused::Full);
        }
        self.buf.fill(0);
        for (slot, byte) in self.buf.iter_mut().zip(text.bytes()) {
            *slot = byte;
        }
        self.len = text.len();
        self.cursor = self.len;
        Ok(())
    }

    /// Takes the line for entering: the text, with the line emptied and, when it was not empty, kept as the line to recall.
    pub fn take(&mut self) -> String {
        let text = String::from(self.text());
        self.remember(&text);
        self.clear();
        text
    }

    /// Keeps `text` as the line to recall; an empty one changes nothing, and a line too long for the entry line is not kept.
    pub fn remember(&mut self, text: &str) {
        if text.is_empty() || text.len() > ENTRY_BYTES {
            return;
        }
        self.last.fill(0);
        for (slot, byte) in self.last.iter_mut().zip(text.bytes()) {
            *slot = byte;
        }
        self.last_len = text.len();
    }

    /// Sets the line to recall to `text`, empty or not: the console puts back what a click's own entry took.
    pub fn restore_last(&mut self, text: &str) {
        self.last.fill(0);
        self.last_len = 0;
        self.remember(text);
    }

    /// Puts the last line entered on the entry line, the cursor at its end. Without one nothing is done, and false.
    pub fn recall(&mut self) -> bool {
        if self.last_len == 0 {
            return false;
        }
        let text = String::from(self.last());
        self.set(&text).is_ok()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn typed(line: &mut EntryLine, text: &str) {
        for b in text.bytes() {
            line.type_char(b).unwrap();
        }
    }

    // REQ: OA-UI-029
    #[test]
    fn typing_at_the_end_appends_in_either_mode() {
        for toggled in [false, true] {
            let mut line = EntryLine::new();
            if toggled {
                line.toggle_mode();
            }
            typed(&mut line, "QZ 110");
            assert_eq!((line.text(), line.cursor()), ("QZ 110", 6));
        }
    }

    // REQ: OA-UI-029
    #[test]
    fn overstrike_replaces_the_character_under_the_cursor_and_insert_pushes_the_rest_right() {
        let mut line = EntryLine::new();
        assert!(line.overstrike());
        typed(&mut line, "QZ 110 UAL1");
        for _ in 0..7 {
            line.move_cursor(false);
        }
        // Overstrike: `110` becomes `120` where the cursor stands.
        assert_eq!(line.cursor(), 4);
        line.type_char(b'2').unwrap();
        assert_eq!(
            (line.text(), line.cursor(), line.len()),
            ("QZ 120 UAL1", 5, 11)
        );
        line.toggle_mode();
        assert!(!line.overstrike());
        // Insert: a character goes in at the cursor and the rest moves right.
        line.move_cursor(false);
        line.type_char(b'5').unwrap();
        assert_eq!(
            (line.text(), line.cursor(), line.len()),
            ("QZ 1520 UAL1", 5, 12)
        );
        // Back to overstrike: one is replaced again.
        line.toggle_mode();
        line.type_char(b'0').unwrap();
        assert_eq!(line.text(), "QZ 1500 UAL1");
    }

    // REQ: OA-UI-029
    #[test]
    fn backspace_takes_off_the_character_before_the_cursor_and_closes_the_gap() {
        let mut line = EntryLine::new();
        typed(&mut line, "ABCD");
        line.move_cursor(false);
        line.backspace();
        assert_eq!((line.text(), line.cursor()), ("ABD", 2));
        line.cursor_to_end();
        line.backspace();
        line.backspace();
        line.backspace();
        line.backspace();
        assert_eq!((line.text(), line.cursor(), line.len()), ("", 0, 0));
    }

    // REQ: OA-UI-029
    #[test]
    fn a_full_line_refuses_an_added_character_and_overstrike_still_replaces() {
        let mut line = EntryLine::new();
        let full: String = core::iter::repeat_n('A', ENTRY_BYTES).collect();
        line.set(&full).unwrap();
        assert_eq!(line.type_char(b'B'), Err(Refused::Full));
        line.move_cursor(false);
        line.type_char(b'C').unwrap();
        assert!(line.text().ends_with('C'));
        line.toggle_mode();
        line.move_cursor(false);
        assert_eq!(line.type_char(b'D'), Err(Refused::Full));
        assert_eq!(line.len(), ENTRY_BYTES);
        assert_eq!(line.type_char(0x07), Err(Refused::NotAscii));
        assert_eq!(line.set("a\u{e9}"), Err(Refused::NotAscii));
    }

    // REQ: OA-UI-030
    #[test]
    fn the_line_entered_is_recalled_after_the_line_is_emptied() {
        let mut line = EntryLine::new();
        assert!(!line.recall());
        typed(&mut line, "HEADING 270 UAL2064");
        assert_eq!(line.take(), "HEADING 270 UAL2064");
        assert_eq!(line.text(), "");
        assert_eq!(line.last(), "HEADING 270 UAL2064");
        assert!(line.recall());
        assert_eq!((line.text(), line.cursor()), ("HEADING 270 UAL2064", 19));
        // An empty line entered keeps the line to recall; a new one replaces it.
        line.clear();
        assert_eq!(line.take(), "");
        assert_eq!(line.last(), "HEADING 270 UAL2064");
        typed(&mut line, "QZ 110");
        line.take();
        assert_eq!(line.last(), "QZ 110");
    }

    // Break: let the cursor pass the end.
    // REQ: OA-UI-029
    #[test]
    fn the_cursor_moves_right_to_the_end_and_no_farther() {
        let mut line = EntryLine::default();
        assert!(line.is_empty() && line.overstrike());
        line.move_cursor(true);
        assert_eq!(line.cursor(), 0);
        typed(&mut line, "AB");
        assert!(!line.is_empty());
        line.move_cursor(false);
        line.move_cursor(false);
        for want in [1, 2, 2] {
            line.move_cursor(true);
            assert_eq!(line.cursor(), want);
        }
    }

    // Break: cut a long text to the line's length, or keep it to recall.
    // REQ: OA-UI-029, OA-UI-030
    #[test]
    fn a_text_too_long_for_the_line_is_refused_and_is_not_kept_to_recall() {
        let mut line = EntryLine::new();
        line.set("QZ 110").unwrap();
        line.remember("QZ 120");
        let long: String = core::iter::repeat_n('A', ENTRY_BYTES + 1).collect();
        assert_eq!(line.set(&long), Err(Refused::Full));
        assert_eq!((line.text(), line.cursor()), ("QZ 110", 6));
        line.remember(&long);
        assert_eq!(line.last(), "QZ 120");
    }

    // Break: leave the old line when the one put back is empty.
    // REQ: OA-UI-030
    #[test]
    fn the_line_to_recall_is_put_back_as_it_was_empty_or_not() {
        let mut line = EntryLine::new();
        line.remember("HEADING 270 UAL2064");
        for text in ["QZ 110", ""] {
            line.restore_last(text);
            assert_eq!(line.last(), text);
        }
        assert!(!line.recall());
    }
}
