//! What the frame says of the neighbours, kept with the picture so that a copy of the session shows
//! it too: the lost links (OA-DSP-197) and the notices that still stand (OA-IFC-036).

use super::ControllerNotice;

/// How long a notice stands on the frame (our own time): long enough to be read and acted on by
/// voice. The doubt it leaves on the flight stands by itself until it is settled (OA-IFC-031).
pub const NOTICE_STANDS_NS: i64 = 120_000_000_000;
/// The most notices the frame has in words. Of more, one place says how many more there are.
pub const NOTICES_SHOWN: usize = 4;
/// The most notices kept, so that a neighbour cannot fill the memory; past it the oldest goes.
const NOTICES_KEPT: usize = 999;
/// What follows the count of the notices the frame has no words of (MSG-866).
pub const NOTICES_MORE: &str = " MORE NEIGHBOUR NOTICES - CHECK HANDOFFS AND POINT OUTS";

/// The lost links and the standing notices, the newest last.
#[derive(Clone, Debug, Default)]
pub(crate) struct NeighbourStrip {
    pub(crate) lost: Vec<[u8; 4]>,
    told: Vec<(i64, String)>,
}

fn stands(at_ns: i64, now_ns: i64) -> bool {
    now_ns.saturating_sub(at_ns) < NOTICE_STANDS_NS
}

impl NeighbourStrip {
    /// Whether no link is lost and no notice is kept.
    pub(crate) fn is_empty(&self) -> bool {
        self.lost.is_empty() && self.told.is_empty()
    }

    /// Keeps what the exchange has for the controller, and forgets what no longer stands.
    pub(crate) fn tell(&mut self, notices: &[ControllerNotice]) {
        let Some(newest) = notices.last() else {
            return;
        };
        let new = notices.iter().map(|n| (n.at_ns, n.text.clone()));
        self.told.extend(new);
        self.told.retain(|(at_ns, _)| stands(*at_ns, newest.at_ns));
        let over = self.told.len().saturating_sub(NOTICES_KEPT);
        self.told.drain(..over);
    }

    /// The notices the frame of `now_ns` has in words, newest first, and how many more stand.
    pub(crate) fn standing(&self, now_ns: i64) -> (impl Iterator<Item = &str>, usize) {
        let all = move || self.told.iter().rev().filter(move |n| stands(n.0, now_ns));
        let count = all().count();
        let words = if count > NOTICES_SHOWN {
            NOTICES_SHOWN - 1
        } else {
            count
        };
        (all().take(words).map(|n| n.1.as_str()), count - words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(at_ns: i64, text: &str) -> ControllerNotice {
        ControllerNotice {
            at_ns,
            peer: *b"KZDC",
            text: text.to_owned(),
            telling: None,
        }
    }

    fn standing(strip: &NeighbourStrip, now_ns: i64) -> (Vec<&str>, usize) {
        let (words, more) = strip.standing(now_ns);
        (words.collect(), more)
    }

    // REQ: OA-IFC-036
    #[test]
    fn the_newest_notices_stand_for_two_minutes_and_the_rest_are_counted() {
        let mut strip = NeighbourStrip::default();
        assert_eq!(standing(&strip, 0), (vec![], 0));
        strip.tell(&[notice(0, "A"), notice(0, "B")]);
        strip.tell(&[notice(10, "C"), notice(10, "D")]);
        assert_eq!(standing(&strip, 10), (vec!["D", "C", "B", "A"], 0));
        strip.tell(&[notice(20, "E")]);
        assert_eq!(standing(&strip, 20), (vec!["E", "D", "C"], 2));
        // The first two have stood their time, then the next two.
        assert_eq!(standing(&strip, NOTICE_STANDS_NS - 1).1, 2);
        let after = standing(&strip, NOTICE_STANDS_NS);
        assert_eq!(after, (vec!["E", "D", "C"], 0));
        assert_eq!(standing(&strip, NOTICE_STANDS_NS + 10), (vec!["E"], 0));
        assert_eq!(standing(&strip, NOTICE_STANDS_NS + 20), (vec![], 0));
    }

    // REQ: OA-IFC-036
    #[test]
    fn a_flood_of_notices_keeps_the_newest_in_the_room_there_is() {
        let mut strip = NeighbourStrip::default();
        for n in 0..=NOTICES_KEPT {
            strip.tell(&[notice(0, &n.to_string())]);
        }
        assert_eq!(strip.told.len(), NOTICES_KEPT);
        let oldest = strip.told.first().map(|n| n.1.as_str());
        assert_eq!(oldest, Some("1"), "the one before it is gone");
        assert_eq!(standing(&strip, 0).1, NOTICES_KEPT - 3);
    }
}
