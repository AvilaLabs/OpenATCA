//! What the record cannot hold through no fault of its handling (OA-MEAS-007): a message of a plan
//! that was over before the session first held it, and a message the session was never fed.

use crate::feeds::Eram;
use crate::shadow::{ended, Class, Report, Table};

/// The class of a difference at the message `m` of the flight whose messages are `msgs`, when the
/// run itself explains it. `held` says whether our record had the flight where it was read.
pub(crate) fn unfed_class(
    msgs: &[&Eram],
    m: &Eram,
    held: bool,
    ours: &Table,
    report: &Report,
) -> Option<Class> {
    if report.updates_ms.is_some_and(|(_, last)| m.recv_ms >= last) {
        return Some(Class::AfterLastUpdate);
    }
    if held {
        return None;
    }
    let own = report.centre.feed_code();
    let mut copy = msgs.iter().filter(|n| n.centre == own);
    if ours.at(m.gufi, i64::MAX).is_none() {
        // Never held: the table has no plan to end when every message of the copy ends it.
        copy.all(|n| ended(n.status))
            .then_some(Class::EndedOnFirstSight)
    } else {
        copy.take_while(|n| n.recv_ms <= m.recv_ms)
            .all(|n| ended(n.status))
            .then_some(Class::EndedBeforeHeld)
    }
}
