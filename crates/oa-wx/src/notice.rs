//! The words the scope shows about the weather layer and about a weather file that was refused
//! (OA-WX-014, OA-WX-015). The engine writes them into the layer's header record; a display draws
//! them as they are. Each is a row of `docs/operations/messages.toml`.

use crate::levels::Mode;
use oa_display_interface as dif;

/// The age of an en route layer: `{age}` is whole minutes, rounded down.
const EN_ROUTE_AGE: &str = "WX ENROUTE MRMS {age} MIN OLD";
/// The age of a terminal layer.
const TERMINAL_AGE: &str = "WX TERMINAL MRMS {age} MIN OLD";
/// The layer is older than its limit and is not drawn.
const STALE: &str = "WX STALE {age} MIN OLD, NOT DRAWN; REPORT TO TECHNICIAN";
/// No weather has been received.
const NOT_RECEIVED: &str = "WX NOT RECEIVED, NOT DRAWN; REPORT TO TECHNICIAN";
/// A file was refused and an earlier good one is still held: `{reason}` is the refusal's own words,
/// `{age}` the age of the good file in whole minutes.
const REFUSED: &str = "WX FILE REFUSED: {reason}; LAST GOOD {age} MIN OLD; REPORT TO TECHNICIAN";
/// A file was refused and none is held.
const REFUSED_NONE: &str = "WX FILE REFUSED: {reason}; NO WEATHER HELD; REPORT TO TECHNICIAN";
/// Something other than a refused file is wrong with the weather input, and a good file is held.
const TROUBLE: &str = "WX {reason}; LAST GOOD {age} MIN OLD; REPORT TO TECHNICIAN";
/// The same with none held.
const TROUBLE_NONE: &str = "WX {reason}; NO WEATHER HELD; REPORT TO TECHNICIAN";
/// The held file cannot be drawn in the view the scope has now.
const NOT_SHOWN: &str = "WX NOT SHOWN AT THIS VIEW, {age} MIN OLD";
/// The block size of the rectangles is coarser than the base size, appended to the age row.
const BLOCK: &str = "BLOCK {factor}";
/// The window lies wholly outside the grid of the product.
const NO_COVERAGE: &str = "WX NO COVERAGE";

/// The age line of a current layer.
pub fn age_text(mode: Mode, age_s: i64) -> String {
    let words = match mode {
        Mode::EnRoute => EN_ROUTE_AGE,
        Mode::Terminal => TERMINAL_AGE,
    };
    words.replace("{age}", &minutes(age_s).to_string())
}

/// The notice of a layer past its limit.
pub fn stale_text(age_s: i64) -> String {
    STALE.replace("{age}", &minutes(age_s).to_string())
}

/// The notice that no weather has been received.
pub fn not_received_text() -> String {
    String::from(NOT_RECEIVED)
}

/// Something wrong with the weather input that is not one file's refusal (OA-WX-021).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The thread that reads and decodes the files has ended.
    Stopped,
    /// The watched directory cannot be read.
    Directory,
    /// A file of it cannot be read.
    File,
    /// The file that is shown could not be put in the store beside the log.
    NotRecorded,
}

impl Trouble {
    /// Every one, in the order they are stated: the first that holds is the one said.
    pub const ALL: [Trouble; 4] = [
        Trouble::Stopped,
        Trouble::Directory,
        Trouble::File,
        Trouble::NotRecorded,
    ];

    pub(crate) fn reason(self) -> &'static str {
        match self {
            Trouble::Directory => "DIRECTORY NOT READ",
            Trouble::File => "FILE NOT READ",
            Trouble::Stopped => "DECODER STOPPED",
            Trouble::NotRecorded => "FILE NOT RECORDED",
        }
    }
}

/// What is said of a refused file: with the age of the last good file held, or `None` when none is.
pub fn refused_text(reason: &str, last_good_age_s: Option<i64>) -> String {
    standing_text(reason, last_good_age_s, false, "")
}

/// What is said of `trouble`.
pub fn trouble_text(trouble: Trouble, last_good_age_s: Option<i64>) -> String {
    standing_text(trouble.reason(), last_good_age_s, true, "")
}

/// A refusal's or a trouble's row with `tail`, what the view says that must not be lost behind it
/// (the block size, no coverage), after it. The reason is cut short where the whole would not fit
/// the frame's text.
pub fn standing_text(reason: &str, age_s: Option<i64>, trouble: bool, tail: &str) -> String {
    let words = match (trouble, age_s) {
        (false, Some(_)) => REFUSED,
        (false, None) => REFUSED_NONE,
        (true, Some(_)) => TROUBLE,
        (true, None) => TROUBLE_NONE,
    };
    let words = words.replace("{age}", &minutes(age_s.unwrap_or(0)).to_string());
    let fixed = words.len() - "{reason}".len() + tail.len();
    let mut end = reason.len().min(dif::TEXT_MAX.saturating_sub(fixed));
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let row = words.replace("{reason}", reason.get(..end).unwrap_or_default());
    format!("{row}{tail}")
}

/// `row` with the block size added when it is coarser than the base size: `factor` source points
/// on a side of one block (0 with no cells).
pub fn with_block(row: &str, factor: u32) -> String {
    if factor > crate::layer::BASE_FACTOR {
        format!("{row} {}", BLOCK.replace("{factor}", &factor.to_string()))
    } else {
        row.to_owned()
    }
}

/// The notice of a window outside the grid.
pub fn no_coverage_text() -> String {
    String::from(NO_COVERAGE)
}

/// The notice of a view the held file cannot be drawn in.
pub fn not_shown_text(age_s: i64) -> String {
    NOT_SHOWN.replace("{age}", &minutes(age_s).to_string())
}

fn minutes(age_s: i64) -> i64 {
    age_s.max(0) / 60
}
