//! What the frame says of the neighbouring facilities: each lost link (OA-DSP-197), and what the
//! exchange with them has for the controller (OA-IFC-036). Class: shell, a child of `presentation`.

use super::{dif, push_status, surv, Presentation, Surveillance};
use crate::interfacility::strip::NOTICES_MORE;

/// What a lost link's status ends with: the order's own recognition (JO 7110.65BB 13-1-15, "continue
/// use of EDST with appropriate recognition that alert data may be affected") and the step.
const LINK_LOST_TAIL: &str = " - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN";

/// Each neighbour whose link is lost, a feed of another kind (JO 7110.65BB 13-1-15). Not a banner
/// line: the reference display says it on the track-loss row.
pub(super) fn link_statuses(p: &mut Presentation, s: &Surveillance, required: u8) {
    for (at, name) in surv::surveillance_neighbours(s).lost.iter().enumerate() {
        let text = format!(
            "LINK {} LOST{LINK_LOST_TAIL}",
            String::from_utf8_lossy(name)
        );
        let subject = u8::try_from(at).unwrap_or(u8::MAX);
        push_status(p, dif::STATUS_LINK_LOST, subject, required, &text);
    }
}

/// The newest notices of the exchange that still stand, newest first, then how many more do.
pub(super) fn notice_statuses(p: &mut Presentation, s: &Surveillance, time_ns: i64) {
    let (shown, more) = surv::surveillance_neighbours(s).standing(time_ns);
    let mut subject = 0;
    for text in shown {
        let kind = dif::STATUS_NEIGHBOUR_NOTICE;
        push_status(p, kind, subject, dif::FLAG_REQUIRED, text);
        subject += 1;
    }
    if more > 0 {
        let text = format!("{more}{NOTICES_MORE}");
        let kind = dif::STATUS_NEIGHBOUR_NOTICE;
        push_status(p, kind, subject, dif::FLAG_REQUIRED, &text);
    }
}
