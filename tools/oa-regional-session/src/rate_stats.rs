//! What the real reports say of how a reported vertical rate ages (row w2-62, OA-CA-065): the
//! change of the reported rate per second between consecutive reports of one aircraft, and the
//! gap between consecutive reports of one aircraft. A measurement only: nothing here reaches an
//! alert. The growth of the margin round a held rate and the age past which it is not held are set
//! from these figures, each written where it is set with the figure it came from.
//!
//! A pair is two consecutive accepted altitude reports of one address, the second newer than the
//! first. Its gap is counted in a histogram of one-second bins to [`GAP_BINS`] seconds, the last
//! bin holding every longer gap. If both reports carried a rate and the gap is at least
//! [`MIN_GAP_NS`] (a shorter gap divides the quantum of the rate by almost nothing), the change of
//! the rate per second goes in a histogram of [`STEP_FPM_S`] steps to [`CHANGE_BINS`] steps, by the
//! class of its gap ([`GAP_CLASS_NS`]). Quantiles are read as the upper edge of the bin that holds
//! them, so a figure taken from here is never below the report.

/// The width of a bin of the change of the rate, feet per minute per second.
pub const STEP_FPM_S: i64 = 10;
/// Bins of the change: 0 to 6,000 ft/min/s in steps of [`STEP_FPM_S`], and one for more.
pub const CHANGE_BINS: usize = 601;
/// Bins of the gap, one second wide; the last holds every longer gap.
pub const GAP_BINS: usize = 61;
/// The shortest gap a change of the rate per second is taken over, nanoseconds.
pub const MIN_GAP_NS: i64 = 1_000_000_000;
/// The upper limits of the gap classes the change is kept by, nanoseconds (the last class is every
/// longer gap).
pub const GAP_CLASS_NS: [i64; 3] = [2_000_000_000, 6_000_000_000, 12_000_000_000];
/// The classes of the gap the change is kept by.
pub const GAP_CLASSES: usize = GAP_CLASS_NS.len() + 1;
const SECOND_NS: i64 = 1_000_000_000;

/// The histograms of a session.
// A7.2: cold struct, one per session, boxed by its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateStats {
    change: [[u32; CHANGE_BINS]; GAP_CLASSES],
    gaps: [u64; GAP_BINS],
    pairs: u64,
    rate_pairs: u64,
    largest_fpm_s: i64,
}

impl Default for RateStats {
    fn default() -> Self {
        RateStats {
            change: [[0; CHANGE_BINS]; GAP_CLASSES],
            gaps: [0; GAP_BINS],
            pairs: 0,
            rate_pairs: 0,
            largest_fpm_s: 0,
        }
    }
}

fn class_of(gap_ns: i64) -> usize {
    GAP_CLASS_NS
        .iter()
        .position(|limit| gap_ns <= *limit)
        .unwrap_or(GAP_CLASSES - 1)
}

/// The quantile `num / den` of a histogram, as the upper edge of its bin in units of `step`; the
/// edge of the last bin if the quantile falls there. `None` for an empty histogram.
fn quantile(
    counts: impl Iterator<Item = u64> + Clone,
    num: u64,
    den: u64,
    step: i64,
) -> Option<i64> {
    let total: u64 = counts.clone().sum();
    if total == 0 {
        return None;
    }
    // The least k with k / total >= num / den, in integers.
    let need = (total.saturating_mul(num)).div_ceil(den).max(1);
    let mut seen = 0_u64;
    let mut edge = 0_i64;
    for (k, n) in counts.enumerate() {
        seen += n;
        edge = (k as i64 + 1) * step;
        if seen >= need {
            break;
        }
    }
    Some(edge)
}

impl RateStats {
    /// Takes the pair of the report of `ns` after the one of `prev_ns` of the same address; each
    /// rate is the one that report carried, if it carried one. A report that is not newer is not a
    /// pair.
    pub fn note_pair(&mut self, prev_ns: i64, prev_fpm: Option<i32>, ns: i64, fpm: Option<i32>) {
        let gap = ns.saturating_sub(prev_ns);
        if gap <= 0 {
            return;
        }
        self.pairs += 1;
        let bin = usize::try_from(gap / SECOND_NS)
            .unwrap_or(0)
            .min(GAP_BINS - 1);
        if let Some(n) = self.gaps.get_mut(bin) {
            *n += 1;
        }
        let (Some(a), Some(b)) = (prev_fpm, fpm) else {
            return;
        };
        if gap < MIN_GAP_NS {
            return;
        }
        // Rounded up, so the figure is never below the report: feet per minute per second.
        let change = (i64::from(b) - i64::from(a)).abs();
        let per_s = (change * SECOND_NS + gap - 1) / gap;
        self.rate_pairs += 1;
        self.largest_fpm_s = self.largest_fpm_s.max(per_s);
        let step = usize::try_from(per_s / STEP_FPM_S)
            .unwrap_or(0)
            .min(CHANGE_BINS - 1);
        if let Some(n) = self
            .change
            .get_mut(class_of(gap))
            .and_then(|class| class.get_mut(step))
        {
            *n = n.saturating_add(1);
        }
    }

    /// Pairs of consecutive reports, and of them the pairs whose change of rate was taken.
    pub fn pairs(&self) -> (u64, u64) {
        (self.pairs, self.rate_pairs)
    }

    /// The largest change of the rate per second taken, ft/min per s.
    pub fn largest_fpm_s(&self) -> i64 {
        self.largest_fpm_s
    }

    /// The quantile `num / den` of the change of the rate per second over every gap class, or of
    /// one class (`Some(k)`), ft/min per s, as the upper edge of its bin.
    pub fn change_quantile(&self, class: Option<usize>, num: u64, den: u64) -> Option<i64> {
        let sums: Vec<u64> = (0..CHANGE_BINS)
            .map(|k| {
                self.change
                    .iter()
                    .enumerate()
                    .filter(|(c, _)| class.is_none_or(|want| want == *c))
                    .map(|(_, bins)| u64::from(bins.get(k).copied().unwrap_or(0)))
                    .sum()
            })
            .collect();
        quantile(sums.into_iter(), num, den, STEP_FPM_S)
    }

    /// The pairs of a gap class whose change was taken.
    pub fn class_pairs(&self, class: usize) -> u64 {
        self.change
            .get(class)
            .map_or(0, |bins| bins.iter().map(|n| u64::from(*n)).sum())
    }

    /// The quantile `num / den` of the gap between consecutive reports, seconds, as the upper edge
    /// of its one-second bin (the last bin is every longer gap).
    pub fn gap_quantile_s(&self, num: u64, den: u64) -> Option<i64> {
        quantile(self.gaps.iter().copied(), num, den, 1)
    }

    /// The pairs whose gap was over `seconds` whole seconds.
    pub fn gaps_over_s(&self, seconds: usize) -> u64 {
        self.gaps.iter().skip(seconds).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = SECOND_NS;

    // REQ: OA-CA-065
    #[test]
    fn a_change_of_rate_is_taken_per_second_of_the_gap_and_rounded_up() {
        let mut r = RateStats::default();
        // 600 ft/min over 4 s is 150 ft/min per s, the bin 15 (150 to 159): its upper edge is 160.
        r.note_pair(0, Some(-1_000), 4 * S, Some(-1_600));
        assert_eq!(r.pairs(), (1, 1));
        assert_eq!(r.largest_fpm_s(), 150);
        assert_eq!(r.change_quantile(None, 999, 1000), Some(160));
        assert_eq!(r.change_quantile(Some(1), 1, 2), Some(160));
        assert_eq!(r.change_quantile(Some(0), 1, 2), None);
        // 100 ft/min over 3 s is 33.33...: rounded up to 34, the bin 3.
        r.note_pair(0, Some(0), 3 * S, Some(100));
        assert_eq!(r.largest_fpm_s(), 150);
        assert_eq!(r.change_quantile(Some(1), 1, 2), Some(40));
    }

    // REQ: OA-CA-065
    #[test]
    fn a_pair_without_two_rates_or_under_a_second_counts_its_gap_only() {
        let mut r = RateStats::default();
        r.note_pair(0, None, 5 * S, Some(100));
        r.note_pair(0, Some(100), 5 * S, None);
        r.note_pair(0, Some(100), S - 1, Some(5_000));
        assert_eq!(r.pairs(), (3, 0));
        assert_eq!(r.gap_quantile_s(1, 2), Some(6));
        // Not newer, or the same time: not a pair at all.
        r.note_pair(5 * S, Some(1), 5 * S, Some(2));
        r.note_pair(5 * S, Some(1), 4 * S, Some(2));
        assert_eq!(r.pairs(), (3, 0));
    }

    // REQ: OA-CA-065
    #[test]
    fn the_gaps_are_read_by_quantile_and_a_long_gap_goes_in_the_last_bin() {
        let mut r = RateStats::default();
        for _ in 0..998 {
            r.note_pair(0, None, 5 * S, None);
        }
        r.note_pair(0, None, 30 * S, None);
        r.note_pair(0, None, 500 * S, None);
        assert_eq!(r.gap_quantile_s(1, 2), Some(6));
        assert_eq!(r.gap_quantile_s(999, 1000), Some(31));
        assert_eq!(r.gap_quantile_s(1, 1), Some(GAP_BINS as i64));
        assert_eq!(r.gaps_over_s(30), 2);
        assert_eq!(RateStats::default().gap_quantile_s(1, 2), None);
    }

    // REQ: OA-CA-065
    #[test]
    fn the_changes_are_kept_by_the_class_of_their_gap_and_the_largest_is_exact() {
        let mut r = RateStats::default();
        r.note_pair(0, Some(0), S, Some(7_000));
        r.note_pair(0, Some(0), 8 * S, Some(80));
        r.note_pair(0, Some(0), 30 * S, Some(300));
        assert_eq!(r.class_pairs(0), 1);
        assert_eq!(r.class_pairs(2), 1);
        assert_eq!(r.class_pairs(3), 1);
        // A class with no pair is zero, a class that does not exist is zero, and a second pair of
        // a class makes two.
        assert_eq!(r.class_pairs(1), 0);
        assert_eq!(r.class_pairs(usize::MAX), 0);
        r.note_pair(0, Some(0), S, Some(70));
        assert_eq!(r.class_pairs(0), 2);
        assert_eq!(r.largest_fpm_s(), 7_000);
        // 7,000 is past the last step: the quantile reads the edge of the last bin.
        assert_eq!(
            r.change_quantile(None, 1, 1),
            Some(CHANGE_BINS as i64 * STEP_FPM_S)
        );
    }
}
