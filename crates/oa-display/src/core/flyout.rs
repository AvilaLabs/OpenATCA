//! The flyout menus of a data block (**core**, B1, B2): what a click on the altitude field or on the fourth line offers,
//! the entry each choice stands for, where a flyout opens, and the dwell margin that keeps a highlight (OA-UI-031 to
//! OA-UI-036). The operated console and the browser demo build a flyout from this module, so the two offer the same
//! choices and write the same entries. A choice never sends anything: it is turned into the line a keyboard would have
//! typed, with the aircraft named, and the console reads that line as it reads any other.
//!
//! Sources. FAA TC-TN06/04 Table 8 (the flyout was used for 68.2 percent of speed, heading and free-text entries),
//! FEWS II 1.2.2.4, TC-TN06/04 3.2.2.1 and TC-10/06 p.60 (dwell emphasis and dwell lock), the vNAS ERAM emulation for the
//! look (community), JO 7110.65 5-4-10 (the fourth line) and 5-13-4 (a reported altitude). The steps, the number of rows,
//! the placement and the limits of the free text are ours.

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// A rectangle `[x0, y0, x1, y1]` in pixels, the first corner in and the second out.
pub type Rect = [i32; 4];

/// How many choices a flyout shows at once, the middle one being the current value.
pub const ROWS: usize = 7;
/// The gap between a block and its flyout, pixels.
pub const GAP_PX: i32 = 4;
/// How far a pointer may leave a held block's box and keep its dwell highlight, pixels (dwell lock).
pub const DWELL_MARGIN_PX: i32 = 6;
/// The most characters of fourth-line free text.
pub const FREE_TEXT_MAX: usize = 16;
/// The word that takes the free text off the fourth line.
pub const FREE_TEXT_CLEAR: &str = "CLEAR";
/// The refusal of free text that is too long or empty.
pub const FREE_TEXT_LENGTH: &str = "FOURTH LINE TEXT TAKES 1 TO 16 CHARACTERS";
/// The refusal of free text with a character other than a letter or a digit.
pub const FREE_TEXT_CHARACTERS: &str = "FOURTH LINE TEXT TAKES LETTERS AND DIGITS ONLY";
/// The refusal of a handoff offer while the aircraft has free text on its fourth line (JO 7110.65 5-4-10).
pub const FREE_TEXT_BEFORE_HANDOFF: &str =
    "REMOVE THE FOURTH LINE TEXT BEFORE THE HANDOFF: QS CLEAR";
/// The reported altitude's lowest and highest value, hundreds of feet (the same range as an assigned altitude).
pub const REPORTED_MIN_HUNDREDS: u32 = 10;
/// See [`REPORTED_MIN_HUNDREDS`].
pub const REPORTED_MAX_HUNDREDS: u32 = 450;

/// A list of values a flyout scrolls through: a lowest, a highest and a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per open flyout section.
pub struct Scale {
    pub lo: i32,
    pub hi: i32,
    pub step: i32,
    /// Whether the list is a circle (a heading goes from 360 to 10) and not a line.
    pub wrap: bool,
}

/// Headings, degrees, 10 to 360 in tens, a circle.
pub const HEADINGS: Scale = Scale {
    lo: 10,
    hi: 360,
    step: 10,
    wrap: true,
};
/// Speeds, knots, the demo's 100 to 500 in tens.
pub const SPEEDS: Scale = Scale {
    lo: 100,
    hi: 500,
    step: 10,
    wrap: false,
};

/// The altitudes a position offers: every thousand feet inside its stratum, and one step beyond each end.
pub fn altitude_scale(floor_ft: i32, ceiling_ft: i32) -> Scale {
    let step = 1_000;
    // First thousand at or above the floor, last at or below the ceiling, then one step beyond.
    let lo = i32::div_euclid(floor_ft.saturating_add(step - 1), step).saturating_mul(step);
    let hi = i32::div_euclid(ceiling_ft, step).saturating_mul(step);
    Scale {
        lo: lo.saturating_sub(step),
        hi: hi.saturating_add(step),
        step,
        wrap: false,
    }
}

impl Scale {
    /// The value of the list nearest `value`, a multiple of the step inside the list.
    pub fn snap(&self, value: i32) -> i32 {
        let half = self.step / 2;
        let near = i32::div_euclid(value.saturating_add(half), self.step).saturating_mul(self.step);
        i32::clamp(near, self.lo, self.hi)
    }

    /// The centre after one step up (`up`) or down: a circle goes round, a line stops at its end.
    pub fn scroll(&self, centre: i32, up: bool) -> i32 {
        let next = if up {
            centre.saturating_add(self.step)
        } else {
            centre.saturating_sub(self.step)
        };
        if self.wrap {
            self.wrapped(next)
        } else {
            i32::clamp(next, self.lo, self.hi)
        }
    }

    fn wrapped(&self, value: i32) -> i32 {
        let span = self.hi - self.lo + self.step;
        i32::rem_euclid(value - self.lo, span) + self.lo
    }

    /// The rows of the flyout, highest first, `centre` in the middle one: `None` where the list has ended.
    pub fn rows(&self, centre: i32, rows: usize) -> Vec<Option<i32>> {
        let half = i32::try_from(rows / 2).unwrap_or(0);
        (0..rows)
            .map(|n| {
                let from_top = half - i32::try_from(n).unwrap_or(0);
                let value = centre.saturating_add(from_top.saturating_mul(self.step));
                if self.wrap {
                    Some(self.wrapped(value))
                } else {
                    (self.lo..=self.hi).contains(&value).then_some(value)
                }
            })
            .collect()
    }
}

/// `ASSIGNED 11000 UAL2064`, the product console's words for an assigned altitude, the aircraft last.
pub fn assigned_altitude_entry(flid: &str, feet: i32) -> String {
    format!("ASSIGNED {feet} {flid}")
}

/// `HEADING 270 UAL2064`, the demo's pilot word for a heading in degrees.
pub fn heading_entry(flid: &str, degrees: i32) -> String {
    format!("HEADING {degrees:03} {flid}")
}

/// `SPEED 250 UAL2064`, the demo's pilot word for a speed in knots.
pub fn speed_entry(flid: &str, knots: i32) -> String {
    format!("SPEED {knots:03} {flid}")
}

/// `REPORTED 110 UAL2064`, a pilot-reported altitude in hundreds of feet for an aircraft with no Mode C (ours).
pub fn reported_altitude_entry(flid: &str, hundreds: u32) -> String {
    format!("REPORTED {hundreds:03} {flid}")
}

/// `QS TEXT UAL2064`, free text on the fourth line, or the line with `CLEAR` to take it off. The text is checked as
/// [`check_free_text`] checks it.
pub fn free_text_entry(flid: &str, text: &str) -> Result<String, &'static str> {
    check_free_text(text)?;
    Ok(format!("QS {text} {flid}"))
}

/// What the fourth line takes (ours; JO 7110.65 5-4-10 limits the line to authorised messages, directives and letters of
/// agreement and names no character set): one to [`FREE_TEXT_MAX`] characters, letters and digits only, one word, shown
/// in capitals. `CLEAR` is the word that takes the text off, so it cannot be text.
pub fn check_free_text(text: &str) -> Result<(), &'static str> {
    if text.is_empty() || text.len() > FREE_TEXT_MAX {
        return Err(FREE_TEXT_LENGTH);
    }
    if !text.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(FREE_TEXT_CHARACTERS);
    }
    Ok(())
}

/// Whether two rectangles share a pixel.
pub fn overlaps(a: &Rect, b: &Rect) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Whether a pointer at `(x, y)` is in `held` grown by `margin` on every side: the dwell lock keeps the highlight of a
/// held block there.
pub const fn dwell_keeps(held: &Rect, margin: i32, x: i32, y: i32) -> bool {
    x >= held[0] - margin && x < held[2] + margin && y >= held[1] - margin && y < held[3] + margin
}

#[derive(Clone, Copy)]
enum Side {
    Right,
    Left,
    Below,
    Above,
}

/// The sides to try, the one away from the nearest alert first, then the two across it, and the side toward the alert last.
fn sides(from: (i32, i32), alert: Option<(i32, i32)>) -> [Side; 4] {
    let Some((ax, ay)) = alert else {
        return [Side::Right, Side::Left, Side::Below, Side::Above];
    };
    let (dx, dy) = (ax - from.0, ay - from.1);
    let away_x = if dx > 0 { Side::Left } else { Side::Right };
    let toward_x = if dx > 0 { Side::Right } else { Side::Left };
    let away_y = if dy > 0 { Side::Above } else { Side::Below };
    let toward_y = if dy > 0 { Side::Below } else { Side::Above };
    if dx.abs() >= dy.abs() {
        [away_x, away_y, toward_y, toward_x]
    } else {
        [away_y, away_x, toward_x, toward_y]
    }
}

/// Where a flyout of `size` (width, height) opens beside the block `anchor`: on the side away from the nearest alert
/// (`alert`, the middle of it), slid along the block's edge until it clears every rectangle of `avoid`, and always inside
/// `bounds`. None when no place beside the block clears them all; the flyout is then not opened.
pub fn place(
    anchor: &Rect,
    size: (i32, i32),
    avoid: &[Rect],
    bounds: &Rect,
    alert: Option<(i32, i32)>,
) -> Option<Rect> {
    let (w, h) = size;
    let mid = ((anchor[0] + anchor[2]) / 2, (anchor[1] + anchor[3]) / 2);
    let reach = (bounds[2] - bounds[0]).max(bounds[3] - bounds[1]);
    let step = 4;
    let fits = |r: &Rect| {
        r[0] >= bounds[0]
            && r[1] >= bounds[1]
            && r[2] <= bounds[2]
            && r[3] <= bounds[3]
            && avoid.iter().all(|a| !overlaps(r, a))
    };
    for side in sides(mid, alert) {
        let mut slide = 0;
        while slide <= reach {
            for d in [slide, -slide] {
                let (x0, y0) = match side {
                    Side::Right => (anchor[2] + GAP_PX, anchor[1] + d),
                    Side::Left => (anchor[0] - GAP_PX - w, anchor[1] + d),
                    Side::Below => (anchor[0] + d, anchor[3] + GAP_PX),
                    Side::Above => (anchor[0] + d, anchor[1] - GAP_PX - h),
                };
                let r = [x0, y0, x0 + w, y0 + h];
                if fits(&r) {
                    return Some(r);
                }
                if slide == 0 {
                    break;
                }
            }
            slide += step;
        }
    }
    None
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    // REQ: OA-UI-031
    #[test]
    fn the_altitudes_offered_are_the_strata_thousands_and_one_step_beyond() {
        let low = altitude_scale(9_000, 23_999);
        assert_eq!((low.lo, low.hi, low.step), (8_000, 24_000, 1_000));
        let high = altitude_scale(24_000, 45_000);
        assert_eq!((high.lo, high.hi), (23_000, 46_000));
        // A floor between thousands rounds up to the first thousand inside, then one step down.
        assert_eq!(altitude_scale(9_500, 20_000).lo, 9_000);
        let rows = low.rows(11_000, ROWS);
        assert_eq!(
            rows,
            [14_000, 13_000, 12_000, 11_000, 10_000, 9_000, 8_000].map(Some)
        );
        // Near an end the list stops: nothing above the step beyond the ceiling is offered.
        let top = low.rows(24_000, ROWS);
        assert_eq!(top[..3], [None, None, None]);
        assert_eq!(top[3], Some(24_000));
        assert_eq!(top[6], Some(21_000));
        assert_eq!(low.snap(11_400), 11_000);
        assert_eq!(low.snap(11_500), 12_000);
        assert_eq!(low.snap(2_000), 8_000);
        assert_eq!(low.snap(60_000), 24_000);
    }

    // REQ: OA-UI-031
    #[test]
    fn scrolling_moves_one_step_and_stops_at_the_ends_of_a_line() {
        let low = altitude_scale(9_000, 23_999);
        assert_eq!(low.scroll(11_000, true), 12_000);
        assert_eq!(low.scroll(11_000, false), 10_000);
        assert_eq!(low.scroll(24_000, true), 24_000);
        assert_eq!(low.scroll(8_000, false), 8_000);
        // A heading goes round.
        assert_eq!(HEADINGS.scroll(360, true), 10);
        assert_eq!(HEADINGS.scroll(10, false), 360);
        let rows = HEADINGS.rows(360, ROWS);
        assert_eq!(rows[0], Some(30));
        assert_eq!(rows[3], Some(360));
        assert_eq!(rows[6], Some(330));
        assert_eq!(SPEEDS.scroll(500, true), 500);
        assert_eq!(SPEEDS.snap(247), 250);
        assert_eq!(SPEEDS.rows(100, ROWS)[4], None);
    }

    // REQ: OA-UI-032
    #[test]
    fn a_choice_is_the_line_a_keyboard_would_type_with_the_aircraft_named() {
        assert_eq!(
            assigned_altitude_entry("UAL2064", 11_000),
            "ASSIGNED 11000 UAL2064"
        );
        assert_eq!(heading_entry("UAL2064", 90), "HEADING 090 UAL2064");
        assert_eq!(speed_entry("UAL2064", 250), "SPEED 250 UAL2064");
        assert_eq!(
            reported_altitude_entry("UAL2064", 110),
            "REPORTED 110 UAL2064"
        );
        assert_eq!(free_text_entry("UAL2064", "WX").unwrap(), "QS WX UAL2064");
        assert_eq!(
            free_text_entry("UAL2064", FREE_TEXT_CLEAR).unwrap(),
            "QS CLEAR UAL2064"
        );
    }

    // REQ: OA-UI-036
    #[test]
    fn free_text_is_one_to_sixteen_letters_or_digits() {
        assert_eq!(check_free_text("A"), Ok(()));
        assert_eq!(check_free_text("ABCDEFGHIJKLMNOP"), Ok(()));
        assert_eq!(check_free_text("ABCDEFGHIJKLMNOPQ"), Err(FREE_TEXT_LENGTH));
        assert_eq!(check_free_text(""), Err(FREE_TEXT_LENGTH));
        for bad in ["A B", "A-B", "A/B", "A*", "\u{e9}"] {
            assert_eq!(check_free_text(bad), Err(FREE_TEXT_CHARACTERS), "{bad}");
        }
        assert_eq!(free_text_entry("UAL1", "A B"), Err(FREE_TEXT_CHARACTERS));
    }

    // REQ: OA-UI-033
    #[test]
    fn a_flyout_opens_on_the_side_away_from_the_alert_and_never_over_an_alert() {
        let bounds = [0, 100, 960, 840];
        let anchor = [400, 300, 460, 340];
        let size = (50, 120);
        // No alert: the right.
        assert_eq!(
            place(&anchor, size, &[], &bounds, None),
            Some([464, 300, 514, 420])
        );
        // An alert to the right, near: the left.
        let alert = [520, 280, 600, 300];
        let got = place(&anchor, size, &[alert], &bounds, Some((560, 290))).unwrap();
        assert!(got[2] <= anchor[0], "{got:?}");
        // An alert to the left, below and above, each nearer along that axis: the opposite side.
        for (alert, want) in [
            ((330, 321), [464, 300, 514, 420]),
            ((431, 420), [400, 176, 450, 296]),
            ((431, 220), [400, 344, 450, 464]),
        ] {
            assert_eq!(place(&anchor, size, &[], &bounds, Some(alert)), Some(want));
        }
        // Alerts all round: it slides along the edge to the first clear place.
        let wall = [[464, 100, 560, 330], [100, 100, 396, 840]];
        let got = place(&anchor, size, &wall, &bounds, Some((520, 200))).unwrap();
        assert!(wall.iter().all(|w| !overlaps(&got, w)), "{got:?}");
        assert!(!overlaps(&got, &anchor));
        // Nowhere clear: no flyout.
        let all = [[0, 100, 960, 840]];
        // The block is itself inside the bounds, so every try overlaps the alert.
        assert_eq!(place(&anchor, size, &all, &bounds, None), None);
        // Always inside the bounds.
        let edge = [900, 300, 950, 340];
        let got = place(&edge, size, &[], &bounds, None).unwrap();
        assert!(got[2] <= bounds[2] && got[0] >= bounds[0], "{got:?}");
    }

    // REQ: OA-UI-035
    #[test]
    fn the_dwell_margin_holds_a_pointer_just_outside_the_box_and_no_farther() {
        let held = [100, 100, 160, 140];
        assert!(dwell_keeps(&held, DWELL_MARGIN_PX, 100, 100));
        assert!(dwell_keeps(&held, DWELL_MARGIN_PX, 94, 94));
        assert!(dwell_keeps(&held, DWELL_MARGIN_PX, 165, 145));
        assert!(!dwell_keeps(&held, DWELL_MARGIN_PX, 93, 120));
        assert!(!dwell_keeps(&held, DWELL_MARGIN_PX, 166, 120));
        assert!(!dwell_keeps(&held, DWELL_MARGIN_PX, 120, 146));
        assert!(!dwell_keeps(&held, DWELL_MARGIN_PX, 120, 93));
    }
}
