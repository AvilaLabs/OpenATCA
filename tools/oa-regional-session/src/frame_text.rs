//! The text file the console and the recorded run write of each frame, held to a bound: a frame whose text is longer is
//! cut there and the last line of the file says so, and formatting stops, so a crowded picture
//! costs no more than the bound (OA-DIF-053).

use std::fmt::{self, Write};

/// The most bytes of a frame's text file.
pub(crate) const FRAME_TEXT_BYTES: usize = 512 * 1024;

/// The last line of a file that was cut (message row `MSG-230`).
const CUT: &str = "frame report exceeds 512 KiB; REPORT TO TECHNICIAN";

/// Takes text up to `room` bytes and refuses the piece that does not fit, which ends the
/// formatting.
struct Bounded {
    text: String,
    room: usize,
}

impl Write for Bounded {
    fn write_str(&mut self, piece: &str) -> fmt::Result {
        if piece.len() > self.room - self.text.len() {
            return Err(fmt::Error);
        }
        self.text.push_str(piece);
        Ok(())
    }
}

/// `content` as text of at most `limit` bytes, cut with its last line saying so when it is longer.
pub(crate) fn bounded(limit: usize, content: fmt::Arguments<'_>) -> String {
    let mut out = Bounded {
        text: String::new(),
        room: limit.saturating_sub(CUT.len() + 2),
    };
    if out.write_fmt(content).is_err() {
        out.text.push('\n');
        out.text.push_str(CUT);
        out.text.push('\n');
    }
    out.text
}

#[cfg(test)]
mod tests {
    use super::{bounded, CUT};

    // Derivation: with a limit of 100 the room is 100 less the last line and its two line ends.
    // REQ: OA-DIF-053
    #[test]
    fn a_text_that_fits_is_whole_and_a_longer_one_is_cut_at_a_piece_and_says_so() {
        let room = 100 - CUT.len() - 2;
        let fits = "x".repeat(room);
        assert_eq!(bounded(100, format_args!("{fits}")), fits);
        let cut = bounded(100, format_args!("{fits}{}", "y"));
        assert_eq!(cut, format!("{fits}\n{CUT}\n"));
        assert_eq!(cut.len(), 100);
        // A piece is taken whole or not at all, so no character is split.
        let cut = bounded(100, format_args!("{}{}{}", "ab", "é".repeat(room), "z"));
        assert_eq!(cut, format!("ab\n{CUT}\n"));
    }
}
