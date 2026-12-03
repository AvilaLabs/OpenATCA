//! The two alert lists' geometry (**core**, B1, B2): the conflict-alert list at the top right and
//! the terrain-alert list at the top left of the scope, each a heading and up to eight rows, in
//! the alert colour, under the status strip. The numbers are the session's own, kept here so the
//! session and the frame check read one set. Integer arithmetic throughout.

use crate::core::profile::follow_size;

/// Today's text size of the list rows and headings, pixels (quick-read class).
pub const SIZE: u8 = 10;
/// The "CA" pair label on the scope: today's size, pixels (quick-read class).
pub const PAIR_LABEL_SIZE: u8 = 10;
/// Row pitch at [`SIZE`]: the height of a size 10 text row, so rows never overlap. At other sizes
/// it follows the size by [`follow_size`].
pub const PITCH_PX: u32 = 16;
/// Distance of the lists from the strip above and the frame edge beside them.
pub const MARGIN_PX: i32 = 8;
/// Rows of each list below its heading.
pub const ROWS: usize = 8;
/// Lines of the conflict-alert list at its fullest: heading, doubt note and rows.
pub const CA_LINES: usize = 2 + ROWS;
/// Lines of the terrain-alert list at its fullest: heading and rows.
pub const MSAW_LINES: usize = 1 + ROWS;
/// Characters of a heading at its longest (`CA 4294967295 (+4294967295 NOT LISTED)` is 38) and of
/// a conflict-alert row (two eight-character identities, `/`, `?` and ` NO POSITION` is 33, the
/// terrain-alert row 32). A list is as wide as its longest line.
pub const HEADING_CHARS: usize = 38;
pub const CA_ROW_CHARS: usize = 33;
pub const MSAW_ROW_CHARS: usize = 32;

/// Pitch of the rows at text size `size`: [`PITCH_PX`] grown by 7/6 px per size step over
/// [`SIZE`]. `None` on overflow.
pub fn pitch_px(size: u8) -> Option<u32> {
    follow_size(PITCH_PX, SIZE, size)
}
