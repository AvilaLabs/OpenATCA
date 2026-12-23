//! What the tag audit counted in each half of the flash, the aircraft in an alert apart from the
//! others (rows w4-21, w2-54, OA-REG-085): how many showed their altitude, how many had no place,
//! and the leader lines with those that run through another block's box. Nothing here is a finding of the
//! audit; `check_tag_audit.py` holds the rate over every line of each half to its limit (OA-DSP-149)
//! and reads these rows. Shell (B1, B7).
use super::Drawn;
use crate::block_marks::flash_clock_ns;
use oa_display::core::text::{text_new, text_str};
use oa_display::core::traffic::{
    altitude_line_text, flash_at, AssignedAltitude, Flash, NO_ALT, NO_VRATE, UNKNOWN_OWNER_MARK,
};
use std::fmt::Write;

/// What a frame drew of one aircraft's altitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Altitude {
    /// The altitude row of its block is drawn.
    Shown,
    /// The altitude is known and no row of the block shows it.
    Left,
    /// The aircraft has no altitude to show.
    Unknown,
}

/// What the rows drawn of a block (`texts`, no empty ones) show of the aircraft's altitude: its row
/// is the text the traffic build writes for it, with the unknown owner's mark or without.
pub fn altitude_drawn(
    alt_ft: Option<i32>,
    vrate_fpm: Option<i16>,
    assigned: Option<&AssignedAltitude>,
    texts: &[&str],
) -> Altitude {
    let Some(alt_ft) = alt_ft.filter(|&alt| alt != NO_ALT) else {
        return Altitude::Unknown;
    };
    let mut row = text_new();
    altitude_line_text(&mut row, alt_ft, vrate_fpm.unwrap_or(NO_VRATE), assigned);
    let row = text_str(&row);
    let mark = char::from(UNKNOWN_OWNER_MARK);
    if texts
        .iter()
        .any(|&text| text == row || text.strip_suffix(mark) == Some(row))
    {
        Altitude::Shown
    } else {
        Altitude::Left
    }
}

/// The counts of the aircraft in an alert, or of the others, in one half of the flash. A7.2: cold
/// struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Side {
    /// Blocks drawn, by what they show of the altitude.
    shown: u64,
    left: u64,
    unknown: u64,
    /// Aircraft whose block the declutter hid, and those with no block row at all.
    not_placed: u64,
    no_rows: u64,
    /// Of those not placed, the aircraft with no altitude to lose.
    not_placed_unknown: u64,
    /// Blocks drawn beyond the leader cap.
    beyond_cap: u64,
    /// Leader lines, and where they run through the box of another block: of an aircraft in an
    /// alert, and of one that is not.
    lines: u64,
    through_alerting: u64,
    through_others: u64,
}

/// The counts of one half of the flash. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Half {
    frames: u64,
    alerting: Side,
    others: Side,
    /// Lines on the leader layer that are no block's leader line.
    unowned: Side,
    pairs: u64,
}

impl Half {
    /// The counts a line goes to: `owner` is whether its aircraft is in an alert, none for a line of
    /// no block.
    fn side(&mut self, owner: Option<bool>) -> &mut Side {
        match owner {
            Some(true) => &mut self.alerting,
            Some(false) => &mut self.others,
            None => &mut self.unowned,
        }
    }
}

/// The counts of both halves. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlashSplit {
    on: Half,
    off: Half,
}

impl FlashSplit {
    /// The half the frame at `time_ns` is drawn in, by the clock the scope takes it from.
    fn half(&mut self, time_ns: i64) -> &mut Half {
        match flash_at(flash_clock_ns(time_ns)) {
            Flash::Off => &mut self.off,
            Flash::On | Flash::Static => &mut self.on,
        }
    }

    /// Counts the blocks of one frame.
    pub fn frame(&mut self, time_ns: i64, drawn: &[Drawn]) {
        let half = self.half(time_ns);
        half.frames += 1;
        for t in drawn {
            let side = half.side(Some(t.alerted));
            let Some(bounds) = t.bounds else {
                side.no_rows += u64::from(t.no_rows);
                side.not_placed += u64::from(!t.no_rows);
                side.not_placed_unknown += u64::from(!t.no_rows && t.altitude == Altitude::Unknown);
                continue;
            };
            match t.altitude {
                Altitude::Shown => side.shown += 1,
                Altitude::Left => side.left += 1,
                Altitude::Unknown => side.unknown += 1,
            }
            side.beyond_cap += u64::from(
                super::distance_px(t.centre, bounds) > f64::from(super::super::MAX_LEADER_PX),
            );
        }
    }

    /// Counts one leader line of an aircraft in an alert, of another, or of no block.
    pub fn line(&mut self, time_ns: i64, owner: Option<bool>) {
        self.half(time_ns).side(owner).lines += 1;
    }

    /// Counts one leader line that runs through the box of another block, which is that of an
    /// aircraft in an alert or not.
    pub fn through(&mut self, time_ns: i64, owner: Option<bool>, box_in_alert: bool) {
        let side = self.half(time_ns).side(owner);
        if box_in_alert {
            side.through_alerting += 1;
        } else {
            side.through_others += 1;
        }
    }

    /// Counts the pairs of leader lines of one frame that cross.
    pub fn pairs(&mut self, time_ns: i64, pairs: u64) {
        self.half(time_ns).pairs += pairs;
    }

    /// The figures, a few rows for each half.
    pub fn write(&self, out: &mut String) {
        for (name, half) in [("on", &self.on), ("off", &self.off)] {
            let _ = writeln!(
                out,
                "flash {name} half: {} frames, {} pairs of leader lines crossing",
                half.frames, half.pairs
            );
            for (who, side) in [("in an alert", &half.alerting), ("others", &half.others)] {
                let _ = writeln!(
                    out,
                    "  {name} half, {who}, blocks: {} with the altitude, {} without it, {} of aircraft with no altitude, {} not placed, {} with no row, {} beyond the leader cap",
                    side.shown, side.left, side.unknown, side.not_placed, side.no_rows, side.beyond_cap
                );
                let _ = writeln!(
                    out,
                    "  {name} half, {who}, not placed and with no altitude: {}",
                    side.not_placed_unknown
                );
            }
            let mut every = Side::default();
            for side in [&half.alerting, &half.others, &half.unowned] {
                every.lines += side.lines;
                every.through_alerting += side.through_alerting;
                every.through_others += side.through_others;
            }
            for (who, side) in [
                ("in an alert", &half.alerting),
                ("others", &half.others),
                ("of no block", &half.unowned),
                ("every line", &every),
            ] {
                let through = side.through_alerting + side.through_others;
                let _ = writeln!(
                    out,
                    "  {name} half, {who}, leader lines: {} drawn, {through} through another block's box ({} of one in an alert, {} of another), rate {}",
                    side.lines,
                    side.through_alerting,
                    side.through_others,
                    rate_text(through, side.lines)
                );
            }
        }
    }
}

/// `through` for each of `drawn` lines, to six places, cut and not rounded.
fn rate_text(through: u64, drawn: u64) -> String {
    match (u128::from(through) * 1_000_000).checked_div(u128::from(drawn)) {
        Some(millionths) => format!("{}.{:06}", millionths / 1_000_000, millionths % 1_000_000),
        None => "none drawn".to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    // The altitude is shown when a row drawn is the one the traffic build writes for it: with its
    // trend, in the assigned form, or with the unknown owner's mark after it. Another row that has the
    // same digits in it is not the altitude, and an aircraft with none has none to leave out.
    // REQ: OA-REG-085
    #[test]
    fn an_altitude_is_shown_by_its_own_row_only() {
        let assigned = AssignedAltitude {
            address: 1,
            assigned_ft: 35_000,
            interim_ft: None,
        };
        let of = |assigned, texts: &[&str]| altitude_drawn(Some(35_050), Some(0), assigned, texts);
        assert_eq!(of(None, &["CA!", "UAL1*", "350"]), Altitude::Shown);
        assert_eq!(of(None, &["350*", "LQ"]), Altitude::Shown);
        assert_eq!(of(None, &["CA!", "UAL1*"]), Altitude::Left);
        assert_eq!(of(None, &["UAL350", "Z98 350", "350?"]), Altitude::Left);
        assert_eq!(of(None, &[]), Altitude::Left);
        assert_eq!(of(Some(&assigned), &["UAL1", "350C"]), Altitude::Shown);
        assert_eq!(of(Some(&assigned), &["UAL1", "350"]), Altitude::Left);
        for none in [None, Some(NO_ALT)] {
            assert_eq!(
                altitude_drawn(none, None, None, &["UAL1", "---?"]),
                Altitude::Unknown
            );
        }
        assert_eq!(
            altitude_drawn(Some(35_050), None, None, &["UAL1", "350?"]),
            Altitude::Shown
        );
    }

    // The rate is cut to six places and is said to be missing with no line drawn.
    // REQ: OA-REG-085
    #[test]
    fn a_rate_is_cut_to_six_places() {
        assert_eq!(rate_text(255_988, 246_934), "1.036665");
        assert_eq!(rate_text(2, 3), "0.666666");
        assert_eq!(rate_text(0, 0), "none drawn");
    }
}
