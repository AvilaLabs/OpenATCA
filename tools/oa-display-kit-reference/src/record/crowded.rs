//! The scenario of a picture with more required items than a report holds (OA-DIF-053).

use super::*;

/// The caution and the advisory pairs: with the warnings and the terrain warning 1,101 alerts,
/// over the 1,024 items of a report, which ends among the advisories.
const CAUTIONS: u16 = 500;
const ADVISORIES: u16 = 598;

/// One frame of 1,101 alerts and two statuses. The lesser pairs are suppressed by the controller:
/// they are required and make no sound, which the strip has room to mark for a few events only.
pub(super) fn crowded(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "crowded",
        "1,101 required alerts and two required statuses, more than the 1,024 items of a report: the report holds the two conflict warnings, the terrain warning after every pair, the cautions and the first advisories, and says how many conflict alerts and statuses it left out",
    );
    let mut frame = b.base(0)?;
    for rank in 0..2 + CAUTIONS + ADVISORIES {
        let grade = match rank {
            0 | 1 => dif::GRADE_WARNING,
            _ if rank < 2 + CAUTIONS => 2,
            _ => 1,
        };
        let at = u32::from(rank);
        let tenths = 300 + i32::from(rank);
        let mut pair = conflict_pair(0xA1_0000 + at, 0xA2_0000 + at, grade, rank, tenths);
        if grade != dif::GRADE_WARNING {
            pair.ack = dif::ACK_SUPPRESSED;
        }
        frame.alerts.push(pair);
    }
    let last = 2 + CAUTIONS + ADVISORIES;
    let warning = terrain_alert(b.key(0)?, dif::MARK_WARNING, last, -300);
    frame.alerts.push(warning);
    let words = "SAFETY RECORD INCOMPLETE - REPORT TO TECHNICIAN: 2 ALERT ENDS";
    status(&mut frame, dif::STATUS_RECORD_INCOMPLETE, 0, words);
    status(&mut frame, dif::STATUS_CAPACITY, 2, "12 TRACKS NOT SHOWN");
    let bytes = w.publish(&frame)?;
    w.frame(&bytes, "");
    Ok(w.finish())
}
