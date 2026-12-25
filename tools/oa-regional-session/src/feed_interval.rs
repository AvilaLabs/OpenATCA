//! The expected report interval of a feed (row w2-62, OA-TRK-012): the median gap between the
//! consecutive reports of one aircraft, over every aircraft the feed carries, in a window of the
//! last 60 s of receipt time. A track coasts after three of these (OA-TRK-012), so a feed that
//! reports every 5 s no longer reads as coasting between its reports, and one aircraft that is
//! fading out cannot teach the tracker to expect its own gaps: the figure is the feed's, taken
//! over all of its aircraft, and the track is given the figure of the feed it reports on.
//!
//! The window is 60 s of one-second slots, each a histogram of the gaps seen in it, so a change of
//! the feed's thinning is followed within a minute, 60 s holds at least four reports of an aircraft
//! at the longest interval used (15 s), and the work is a histogram, not a sorted list. The
//! median is read once a second, from at least [`MIN_GAPS`] gaps (fewer is noise, and the
//! configured interval stays in force). It is held to 1 to 15 s ([`MIN_INTERVAL_NS`],
//! [`MAX_INTERVAL_NS`]: 1 s is the configured interval, and a gap over 15 s is a track going
//! away, not a rate), and each second in which the hold changes the figure is counted
//! ([`FeedInterval::clamped`]). Every figure is Avila Labs' own; no FAA value is claimed.

/// Seconds of receipt time the window holds.
pub const WINDOW_S: usize = 60;
/// The width of a gap bin, nanoseconds: an eighth of a second, so that a feed of 1, 3.125 or 5 s
/// has a gap that is the lower edge of its bin.
pub const BIN_NS: i64 = 125_000_000;
/// Bins: 0 to 20 s in steps of [`BIN_NS`], and one for every longer gap.
pub const BINS: usize = 161;
/// The fewest gaps in the window for a figure.
pub const MIN_GAPS: u32 = 100;
/// The least expected interval, nanoseconds.
pub const MIN_INTERVAL_NS: i64 = 1_000_000_000;
/// The greatest expected interval, nanoseconds.
pub const MAX_INTERVAL_NS: i64 = 15_000_000_000;
const SECOND_NS: i64 = 1_000_000_000;

use oa_field_codec::{CodecError, Dec, Enc};

/// The window of a feed.
// A7.2: cold struct, one per feed, boxed by its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedInterval {
    slots: [[u32; BINS]; WINDOW_S],
    total: [u32; BINS],
    /// The second (receipt time) of the slot being filled; `i64::MIN` before the first gap.
    second: i64,
    interval_ns: i64,
    held_low: u64,
    held_high: u64,
    reads: u64,
    gaps: u64,
    /// Taking no gaps: the figure stays zero (a run that measures the session without the feed's
    /// figure, and a test of what the figure changes).
    off: bool,
}

impl Default for FeedInterval {
    fn default() -> Self {
        FeedInterval {
            slots: [[0; BINS]; WINDOW_S],
            total: [0; BINS],
            second: i64::MIN,
            interval_ns: 0,
            held_low: 0,
            held_high: 0,
            reads: 0,
            gaps: 0,
            off: false,
        }
    }
}

fn bin_of(gap_ns: i64) -> usize {
    // Only a gap above zero is taken, so the quotient is never negative.
    usize::try_from(gap_ns / BIN_NS).unwrap_or(0).min(BINS - 1)
}

impl FeedInterval {
    /// Appends the window and its figure (a session's state).
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let FeedInterval {
            slots,
            total,
            second,
            interval_ns,
            held_low,
            held_high,
            reads,
            gaps,
            off,
        } = self;
        for bins in slots.iter().chain(core::iter::once(total)) {
            for count in bins {
                enc.u32(*count);
            }
        }
        enc.i64(*second);
        enc.i64(*interval_ns);
        for count in [held_low, held_high, reads, gaps] {
            enc.u64(*count);
        }
        enc.bool(*off);
    }

    /// Reads what [`FeedInterval::encode`] wrote.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        for bins in self.slots.iter_mut() {
            *bins = dec.u32s()?;
        }
        self.total = dec.u32s()?;
        self.second = dec.i64()?;
        self.interval_ns = dec.i64()?;
        self.held_low = dec.u64()?;
        self.held_high = dec.u64()?;
        self.reads = dec.u64()?;
        self.gaps = dec.u64()?;
        self.off = dec.bool()?;
        Ok(())
    }

    /// The figure in force, nanoseconds: zero until the window holds [`MIN_GAPS`] gaps (the track
    /// keeps the configured interval).
    pub fn interval_ns(&self) -> i64 {
        self.interval_ns
    }

    /// The seconds in which the hold to 1 to 15 s changed the figure.
    pub fn clamped(&self) -> u64 {
        self.held_low + self.held_high
    }

    /// The seconds in which the figure was raised to the least interval, the seconds in which it
    /// was lowered to the greatest, and the seconds in which a figure was read at all.
    pub fn hold_counts(&self) -> (u64, u64, u64) {
        (self.held_low, self.held_high, self.reads)
    }

    /// Stops taking gaps: the figure is zero from now on.
    pub fn switch_off(&mut self) {
        self.off = true;
        self.interval_ns = 0;
    }

    /// The gaps taken since the start.
    pub fn gaps(&self) -> u64 {
        self.gaps
    }

    /// The gaps in the window now.
    pub fn in_window(&self) -> u32 {
        self.total.iter().sum()
    }

    /// Moves the window to the second of `receipt_ns`, dropping the slots it passes, and reads the
    /// figure once for each second it enters. A time before the window's second changes nothing.
    pub fn advance(&mut self, receipt_ns: i64) {
        let now = receipt_ns.div_euclid(SECOND_NS);
        if self.second == i64::MIN {
            self.second = now;
            return;
        }
        if now <= self.second {
            return;
        }
        let steps = (now - self.second).min(WINDOW_S as i64);
        for k in 1..=steps {
            let at = usize::try_from((self.second + k).rem_euclid(WINDOW_S as i64)).unwrap_or(0);
            if let Some(slot) = self.slots.get_mut(at) {
                for (total, n) in self.total.iter_mut().zip(slot.iter_mut()) {
                    *total -= *n;
                    *n = 0;
                }
            }
        }
        self.second = now;
        self.read();
    }

    /// Takes one gap between consecutive reports of an aircraft, nanoseconds, at the receipt time
    /// `receipt_ns`. A gap that is not positive is not a gap.
    pub fn note_gap(&mut self, receipt_ns: i64, gap_ns: i64) {
        if gap_ns <= 0 || self.off {
            return;
        }
        self.advance(receipt_ns);
        let at = usize::try_from(self.second.rem_euclid(WINDOW_S as i64)).unwrap_or(0);
        let bin = bin_of(gap_ns);
        if let Some(n) = self.slots.get_mut(at).and_then(|slot| slot.get_mut(bin)) {
            *n = n.saturating_add(1);
            if let Some(total) = self.total.get_mut(bin) {
                *total = total.saturating_add(1);
            }
            self.gaps += 1;
        }
    }

    /// The figure: the lower edge of the bin that holds the median gap (so that a feed whose gaps
    /// are a whole number of eighths of a second reads exactly that, 1 s as 1 s, and any other is
    /// read at most one bin low), held to 1 to 15 s; zero for a window with too few gaps.
    fn read(&mut self) {
        let n: u32 = self.total.iter().sum();
        if n < MIN_GAPS {
            self.interval_ns = 0;
            return;
        }
        let need = n.div_ceil(2);
        // The counts add up to `n`, which is at least `need`, so a bin always reaches it.
        let mut seen = 0;
        let median_bin = self
            .total
            .iter()
            .position(|count| {
                seen += count;
                seen >= need
            })
            .unwrap_or(0);
        let raw = median_bin as i64 * BIN_NS;
        let held = raw.clamp(MIN_INTERVAL_NS, MAX_INTERVAL_NS);
        self.held_low += u64::from(raw < MIN_INTERVAL_NS);
        self.held_high += u64::from(raw > MAX_INTERVAL_NS);
        self.reads += 1;
        self.interval_ns = held;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = SECOND_NS;

    fn fed(window: &mut FeedInterval, second: i64, gap_ns: i64, count: u32) {
        for _ in 0..count {
            window.note_gap(second * S, gap_ns);
        }
    }

    // REQ: OA-TRK-012
    #[test]
    fn no_figure_until_the_window_holds_enough_gaps_and_then_the_lower_edge_of_the_median_bin() {
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 5 * S, MIN_GAPS - 1);
        w.advance(S);
        assert_eq!((w.interval_ns(), w.in_window()), (0, MIN_GAPS - 1));
        fed(&mut w, 1, 5 * S, 1);
        w.advance(2 * S);
        // 5 s is the lower edge of its bin (5.0 to 5.125 s).
        assert_eq!(w.interval_ns(), 5 * S);
        assert_eq!(w.gaps(), u64::from(MIN_GAPS));
        assert_eq!(w.clamped(), 0);
        assert_eq!(w.hold_counts(), (0, 0, 1));
    }

    // REQ: OA-TRK-012
    #[test]
    fn a_feed_of_one_three_and_an_eighth_or_five_seconds_reads_exactly_that_and_a_jittered_one_at_most_a_bin_low(
    ) {
        for gap_ns in [S, 3_125_000_000, 5 * S, 14 * S] {
            let mut w = FeedInterval::default();
            fed(&mut w, 0, gap_ns, MIN_GAPS);
            w.advance(S);
            assert_eq!(w.interval_ns(), gap_ns);
        }
        // 3.1 s is read at the edge below it, 3 s, one bin low at most.
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 3_100_000_000, MIN_GAPS);
        w.advance(S);
        assert_eq!(w.interval_ns(), 3 * S);
        // A feed a hair under 1 s is held to the least interval.
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 990_000_000, MIN_GAPS);
        w.advance(S);
        assert_eq!((w.interval_ns(), w.clamped()), (S, 1));
    }

    // REQ: OA-TRK-012
    #[test]
    fn the_median_is_the_feeds_and_one_aircraft_of_long_gaps_does_not_move_it() {
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 5 * S, 300);
        // An aircraft fading out reports at 15 s: a hundred of its gaps among 300 of 5 s.
        fed(&mut w, 1, 14 * S, 100);
        w.advance(2 * S);
        assert_eq!(w.interval_ns(), 5 * S);
        // The median moves only when the long gaps are the majority.
        fed(&mut w, 2, 14 * S, 300);
        w.advance(3 * S);
        assert_eq!(w.interval_ns(), 14 * S);
    }

    // REQ: OA-TRK-012
    #[test]
    fn the_figure_is_held_to_one_to_fifteen_seconds_and_each_hold_is_counted() {
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 100_000_000, MIN_GAPS);
        w.advance(S);
        assert_eq!((w.interval_ns(), w.clamped()), (MIN_INTERVAL_NS, 1));
        assert_eq!(w.hold_counts(), (1, 0, 1));
        w.advance(2 * S);
        assert_eq!(
            w.clamped(),
            2,
            "counted for each second the hold changes the figure"
        );
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 40 * S, MIN_GAPS);
        w.advance(S);
        assert_eq!((w.interval_ns(), w.clamped()), (MAX_INTERVAL_NS, 1));
        assert_eq!(
            w.hold_counts(),
            (0, 1, 1),
            "the long hold is counted apart from the short"
        );
        // Exactly 1 s is the lower edge of its bin: read as 1 s, not held.
        let mut w = FeedInterval::default();
        fed(&mut w, 0, S, MIN_GAPS);
        w.advance(S);
        assert_eq!((w.interval_ns(), w.clamped()), (S, 0));
        // Exactly 15 s is the lower edge of its bin: read as 15 s, not held.
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 15 * S, MIN_GAPS);
        w.advance(S);
        assert_eq!((w.interval_ns(), w.clamped()), (MAX_INTERVAL_NS, 0));
        assert_eq!(w.hold_counts(), (0, 0, 1));
    }

    // REQ: OA-TRK-012
    #[test]
    fn a_gap_leaves_the_window_after_sixty_seconds_and_a_gap_that_is_not_positive_is_not_taken() {
        let mut w = FeedInterval::default();
        fed(&mut w, 0, 5 * S, MIN_GAPS);
        w.advance(S);
        assert_eq!(w.interval_ns(), 5 * S);
        w.advance(59 * S);
        assert_eq!(
            w.interval_ns(),
            5 * S,
            "second 0 is still in the window at 59"
        );
        w.advance(60 * S);
        assert_eq!((w.interval_ns(), w.in_window()), (0, 0), "and gone at 60");
        w.note_gap(61 * S, 0);
        w.note_gap(61 * S, -S);
        assert_eq!(w.in_window(), 0);
        // A jump of an hour empties the window in one step; a time in the past changes nothing.
        fed(&mut w, 62, 3 * S, MIN_GAPS);
        w.advance(3_700 * S);
        assert_eq!(w.in_window(), 0);
        let before = w.clone();
        w.advance(10 * S);
        assert_eq!(w, before);
    }
}
