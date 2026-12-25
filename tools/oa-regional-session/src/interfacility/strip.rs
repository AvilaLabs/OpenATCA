//! What the frame says of the neighbours, kept with the picture so that a copy of the session shows
//! it too: the lost links (OA-DSP-197) and the notices that still stand (OA-IFC-036).

use super::{ControllerNotice, MAX_NEIGHBOURS};
use crate::state_column::text_decode;
use oa_field_codec::{CodecError, Dec, Enc};

/// How long a notice stands on the frame (our own time): long enough to be read and acted on by
/// voice. The doubt it leaves on the flight stands by itself until it is settled (OA-IFC-031).
pub const NOTICE_STANDS_NS: i64 = 120_000_000_000;
/// The most notices the frame has in words. Of more, one place says how many more there are.
pub const NOTICES_SHOWN: usize = 4;
/// The most notices kept, so that a neighbour cannot fill the memory; past it the oldest goes.
const NOTICES_KEPT: usize = 999;
/// What follows the count of the notices the frame has no words of (MSG-866).
pub const NOTICES_MORE: &str = " MORE NEIGHBOUR NOTICES - CHECK HANDOFFS AND POINT OUTS";

/// The longest notice written, in bytes.
const MAX_TEXT: usize = 256;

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
    /// Appends the strip. `Err` names what is over its bound.
    pub(crate) fn state_encode(&self, enc: &mut Enc) -> Result<(), &'static str> {
        let NeighbourStrip { lost, told } = self;
        if lost.len() > MAX_NEIGHBOURS || told.len() > NOTICES_KEPT {
            return Err("neighbour strip");
        }
        enc.usize(lost.len());
        lost.iter().for_each(|name| enc.raw(name));
        enc.usize(told.len());
        for (at_ns, text) in told {
            if text.len() > MAX_TEXT {
                return Err("neighbour strip");
            }
            enc.i64(*at_ns);
            enc.usize(text.len());
            enc.raw(text.as_bytes());
        }
        Ok(())
    }

    /// Reads what [`NeighbourStrip::state_encode`] wrote.
    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.lost.clear();
        for _ in 0..dec.len(MAX_NEIGHBOURS, "neighbour strip")? {
            self.lost.push(dec.arr()?);
        }
        self.told.clear();
        for _ in 0..dec.len(NOTICES_KEPT, "neighbour strip")? {
            let at_ns = dec.i64()?;
            let text = text_decode(dec, MAX_TEXT, "neighbour strip")?;
            self.told.push((at_ns, text));
        }
        Ok(())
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
    #![allow(clippy::expect_used, clippy::indexing_slicing)]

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

    // REQ: OA-REG-155
    #[test]
    fn a_strip_comes_back_and_one_over_its_bound_is_refused() {
        let strip = NeighbourStrip {
            lost: vec![*b"KZDC"; MAX_NEIGHBOURS],
            told: vec![(1, "A".repeat(MAX_TEXT)); NOTICES_KEPT],
        };
        let mut enc = Enc::new();
        strip.state_encode(&mut enc).expect("written");
        let mut read = NeighbourStrip::default();
        read.state_decode(&mut Dec::new(&enc.bytes)).expect("read");
        assert_eq!((&read.lost, &read.told), (&strip.lost, &strip.told));
        type Over = fn(&mut NeighbourStrip);
        let over: [Over; 3] = [
            |s| s.lost.push(*b"KZDC"),
            |s| s.told.push((1, String::new())),
            |s| s.told[0].1.push('A'),
        ];
        for change in over {
            let mut long = strip.clone();
            change(&mut long);
            assert_eq!(long.state_encode(&mut Enc::new()), Err("neighbour strip"));
        }
        enc.bytes[0] = 9;
        let refused = read.state_decode(&mut Dec::new(&enc.bytes));
        assert_eq!(refused, Err(CodecError::BadValue("neighbour strip")));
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
