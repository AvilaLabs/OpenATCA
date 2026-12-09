//! What a whole-NAS run keeps of its updates: fixed-size histograms, the same size after one hour
//! as after seventy-two (row w2-66). A run used to keep every update's record to compute the report's
//! percentiles at the end, about 350 bytes a second. The records of each hour now go to the hourly
//! files as they are made, and the report is read from these histograms. Shell (B1, B3, B7).
//!
//! Resolution, stated: a time below the histogram's linear limit (one second for the update, feed, step,
//! lateness and margin; 100 ms for a stage) is kept to the nearest 10 microseconds, which is how the report prints
//! it (`ms` rounds to hundredths of a millisecond), so a percentile below the limit prints as the
//! sorted records would have printed it. A time at or over the limit goes into a logarithmic bucket
//! of 1/64 of an octave (under 1.6 percent), and the percentile of such a time is the bucket's lower
//! edge. Every column's maximum, and the least margin, the worst step and the counts of missed
//! deadlines and of steps over 100 ms, are kept exactly.

use crate::stage_clock::STAGE_COUNT;
use crate::whole_nas::{ms, UpdateSample};
use crate::whole_nas_pace::{margin_ns, signed_ms};

/// Nanoseconds in one linear bin.
const BIN_NS: u64 = 10_000;
/// Linear bins of the headline columns (one second) and of a stage (100 ms).
const HEADLINE_BINS: usize = 100_000;
const STAGE_BINS: usize = 10_000;
/// Sub-buckets of an octave in the logarithmic part, and the octaves it covers (to 2^50 ns, 13 days).
const SUB_BITS: u32 = 6;
const TOP_BIT: u32 = 50;
/// Tracks are counted exactly up to this many.
const TRACK_BINS: usize = 16_384;
/// A step longer than this is a stall in the report, nanoseconds.
const STALL_NS: u64 = 100_000_000;
const SECOND_NS: u64 = 1_000_000_000;

/// One column's distribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hist {
    lin: Vec<u32>,
    log: Vec<u32>,
    /// The first value, nanoseconds, that goes in the logarithmic part.
    limit: u64,
    count: u64,
    max: u64,
}

fn msb(v: u64) -> u32 {
    63 - v.leading_zeros()
}

impl Hist {
    /// An empty histogram whose linear part is `lin_bins` bins of 10 microseconds.
    pub fn with_linear(lin_bins: usize) -> Self {
        let limit = (lin_bins as u64) * BIN_NS - BIN_NS / 2;
        let top = (msb(limit) + 1..=TOP_BIT).count() << SUB_BITS;
        Self {
            lin: vec![0; lin_bins],
            log: vec![0; top + (1 << SUB_BITS)],
            limit,
            count: 0,
            max: 0,
        }
    }

    /// The logarithmic bucket of `v`, which is at least the limit.
    fn log_index(&self, v: u64) -> usize {
        let v = v.min((1u64 << (TOP_BIT + 1)) - 1);
        let m = msb(v);
        let sub = ((v >> (m - SUB_BITS)) & ((1 << SUB_BITS) - 1)) as usize;
        let base = msb(self.limit);
        (((m - base) as usize) << SUB_BITS) + sub
    }

    /// The lower edge of logarithmic bucket `i`, nanoseconds.
    fn log_edge(&self, i: usize) -> u64 {
        let m = msb(self.limit) + (i >> SUB_BITS) as u32;
        let sub = (i & ((1 << SUB_BITS) - 1)) as u64;
        ((1u64 << SUB_BITS) | sub) << (m - SUB_BITS)
    }

    pub fn add(&mut self, ns: u64) {
        self.count += 1;
        self.max = self.max.max(ns);
        if ns < self.limit {
            let at = ((ns + BIN_NS / 2) / BIN_NS) as usize;
            if let Some(bin) = self.lin.get_mut(at) {
                *bin = bin.saturating_add(1);
            }
        } else {
            let at = self.log_index(ns);
            if let Some(bin) = self.log.get_mut(at) {
                *bin = bin.saturating_add(1);
            }
        }
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn max(&self) -> u64 {
        self.max
    }

    /// The value of the `rank`th smallest (1-based) record, 0 for none.
    fn at_rank(&self, rank: u64) -> u64 {
        let rank = rank.clamp(1, self.count.max(1));
        let mut seen = 0u64;
        for (k, n) in self.lin.iter().enumerate() {
            seen += u64::from(*n);
            if seen >= rank {
                return k as u64 * BIN_NS;
            }
        }
        for (i, n) in self.log.iter().enumerate() {
            seen += u64::from(*n);
            if seen >= rank {
                return self.log_edge(i).min(self.max);
            }
        }
        self.max
    }

    /// The nearest-rank percentile, as `scale_run::percentile` takes it.
    pub fn percentile(&self, p: u32) -> u64 {
        if self.count == 0 {
            return 0;
        }
        self.at_rank((self.count * u64::from(p)).div_ceil(100).max(1))
    }

    /// p50, p95, p99 and the exact maximum, as `whole_nas::spread` gives them.
    pub fn spread(&self) -> [u64; 4] {
        [
            self.percentile(50),
            self.percentile(95),
            self.percentile(99),
            self.max,
        ]
    }

    /// The bytes the histogram holds, which never change.
    pub fn bytes(&self) -> u64 {
        ((self.lin.len() + self.log.len()) * 4) as u64
    }
}

/// The run's updates, summarised.
#[derive(Clone, Debug)]
pub struct UpdateSummary {
    count: u64,
    events: u64,
    update: Hist,
    feed: Hist,
    step: Hist,
    outside: Hist,
    late: Hist,
    /// The nanoseconds a step and its lateness used of the second, which is the margin's complement.
    cost: Hist,
    stages: Vec<Hist>,
    tracks: Vec<u32>,
    tracks_max: u32,
    missed: u64,
    slow: u64,
    /// The least margin, and the worst step with its second and margin; `None` before any update.
    least_margin: Option<i64>,
    worst: Option<(u64, u32, i64)>,
    first_rss_kib: Option<u64>,
}

impl Default for UpdateSummary {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateSummary {
    pub fn new() -> Self {
        Self {
            count: 0,
            events: 0,
            update: Hist::with_linear(HEADLINE_BINS),
            feed: Hist::with_linear(HEADLINE_BINS),
            step: Hist::with_linear(HEADLINE_BINS),
            outside: Hist::with_linear(HEADLINE_BINS),
            late: Hist::with_linear(HEADLINE_BINS),
            cost: Hist::with_linear(HEADLINE_BINS),
            stages: (0..STAGE_COUNT)
                .map(|_| Hist::with_linear(STAGE_BINS))
                .collect(),
            tracks: vec![0; TRACK_BINS],
            tracks_max: 0,
            missed: 0,
            slow: 0,
            least_margin: None,
            worst: None,
            first_rss_kib: None,
        }
    }

    /// The summary of `updates`, for the report of a run that kept its records.
    pub fn from_slice(updates: &[UpdateSample]) -> Self {
        let mut summary = Self::new();
        for u in updates {
            summary.add(u);
        }
        summary
    }

    pub fn add(&mut self, u: &UpdateSample) {
        self.count += 1;
        self.events += u64::from(u.events);
        self.update.add(u.update_ns());
        self.feed.add(u.feed_ns);
        self.step.add(u.step_ns);
        self.outside.add(u.outside_stages_ns());
        self.late.add(u.late_ns);
        self.cost.add(u.late_ns.saturating_add(u.step_ns));
        for (hist, ns) in self.stages.iter_mut().zip(u.stage_ns.iter()) {
            hist.add(*ns);
        }
        let at = (u.tracks as usize).min(TRACK_BINS - 1);
        if let Some(bin) = self.tracks.get_mut(at) {
            *bin = bin.saturating_add(1);
        }
        self.tracks_max = self.tracks_max.max(u.tracks);
        let margin = margin_ns(u.late_ns, u.step_ns);
        if margin < 0 {
            self.missed += 1;
        }
        if u.step_ns > STALL_NS {
            self.slow += 1;
        }
        self.least_margin = Some(self.least_margin.map_or(margin, |m| m.min(margin)));
        if self.worst.is_none_or(|(step, _, _)| u.step_ns >= step) {
            self.worst = Some((u.step_ns, u.second, margin));
        }
        self.first_rss_kib.get_or_insert(u.peak_rss_kib);
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    /// Reports summed over the run.
    pub fn events(&self) -> u64 {
        self.events
    }

    /// Updates that missed their deadline at one-times pace.
    pub fn missed(&self) -> u64 {
        self.missed
    }

    pub fn update(&self) -> &Hist {
        &self.update
    }

    pub fn feed(&self) -> &Hist {
        &self.feed
    }

    pub fn step(&self) -> &Hist {
        &self.step
    }

    pub fn outside(&self) -> &Hist {
        &self.outside
    }

    /// Stage `at`'s distribution.
    pub fn stage(&self, at: usize) -> Option<&Hist> {
        self.stages.get(at)
    }

    /// Live tracks: the nearest-rank percentile.
    pub fn tracks_percentile(&self, p: u32) -> u64 {
        if self.count == 0 {
            return 0;
        }
        let rank = (self.count * u64::from(p)).div_ceil(100).max(1);
        let mut seen = 0u64;
        for (k, n) in self.tracks.iter().enumerate() {
            seen += u64::from(*n);
            if seen >= rank {
                return k as u64;
            }
        }
        0
    }

    pub fn tracks_max(&self) -> u32 {
        self.tracks_max
    }

    /// Peak resident memory after the first update, KiB.
    pub fn first_rss_kib(&self) -> u64 {
        self.first_rss_kib.unwrap_or(0)
    }

    /// The bytes the summary holds, which never change.
    pub fn bytes(&self) -> u64 {
        [
            &self.update,
            &self.feed,
            &self.step,
            &self.outside,
            &self.late,
            &self.cost,
        ]
        .iter()
        .map(|h| h.bytes())
        .sum::<u64>()
            + self.stages.iter().map(Hist::bytes).sum::<u64>()
            + (self.tracks.len() * 4) as u64
    }

    /// The report lines of a paced run: the margin's spread and the missed deadlines.
    pub fn paced_lines(&self) -> String {
        // A margin is the second less the cost, so the margin's pth percentile from the least is the
        // cost's (n - index)th from the least, with the index `(n - 1) * p / 100` of the sorted margins.
        let n = self.count;
        let margin_at = |p: u64| {
            if n == 0 {
                return 0;
            }
            let index = (n - 1) * p / 100;
            let cost = self.cost.at_rank(n - index);
            SECOND_NS as i64 - i64::try_from(cost).unwrap_or(i64::MAX)
        };
        let [late_p50, _, late_p99, late_max] = self.late.spread();
        let worst_text = self
            .worst
            .map_or_else(String::new, |(step, second, margin)| {
                format!(
                    "worst step {} ms at second {second}, margin {} ms there",
                    ms(step),
                    signed_ms(margin)
                )
            });
        format!(
            "# one-times pace: margin is the second less lateness and step, per update\n\
             paced updates {n}, missed deadlines {}, margin min {} p1 {} p50 {} ms, lateness p50 {} p99 {} max {} ms\n\
             steps over 100 ms {}; {worst_text}\n",
            self.missed,
            signed_ms(self.least_margin.unwrap_or(0)),
            signed_ms(margin_at(1)),
            signed_ms(margin_at(50)),
            ms(late_p50),
            ms(late_p99),
            ms(late_max),
            self.slow,
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::whole_nas::spread;

    fn sample(step_ms: u64, late_ms: u64, second: u32) -> UpdateSample {
        UpdateSample {
            second,
            events: 3,
            tracks: 7,
            feed_ns: 1_234_567,
            step_ns: step_ms * 1_000_000 + 4_321,
            late_ns: late_ms * 1_000_000,
            stage_ns: [0; STAGE_COUNT],
            peak_rss_kib: 2048,
        }
    }

    // REQ: OA-REG-097
    #[test]
    fn a_time_under_the_linear_limit_prints_as_the_sorted_records_print() {
        let steps: Vec<u64> = (0..1000u64)
            .map(|i| 20_000_000 + (i * 7_919) % 600_000_000 + i)
            .collect();
        let mut h = Hist::with_linear(HEADLINE_BINS);
        for s in &steps {
            h.add(*s);
        }
        let [a, b, c, d] = spread(&steps);
        let [x, y, z, w] = h.spread();
        assert_eq!((ms(a), ms(b), ms(c), ms(d)), (ms(x), ms(y), ms(z), ms(w)));
    }

    // REQ: OA-REG-097
    #[test]
    fn a_time_over_the_limit_is_within_one_part_in_sixty_four_below_and_the_maximum_is_exact() {
        let mut h = Hist::with_linear(HEADLINE_BINS);
        for v in [3_000_000_000u64, 3_000_000_000, 7_654_321_987] {
            h.add(v);
        }
        let p50 = h.percentile(50);
        assert!(
            (3_000_000_000 - 3_000_000_000 / 64..=3_000_000_000).contains(&p50),
            "{p50}"
        );
        assert_eq!(h.max(), 7_654_321_987);
        h.add(u64::MAX);
        assert_eq!(h.max(), u64::MAX);
        assert_eq!(h.count(), 4);
    }

    // REQ: OA-REG-097
    #[test]
    fn the_summary_is_the_same_size_after_a_hundred_thousand_updates() {
        let mut s = UpdateSummary::new();
        let before = s.bytes();
        for i in 0..100_000u32 {
            s.add(&sample(u64::from(i % 90), u64::from(i % 3), i));
        }
        assert_eq!(s.bytes(), before);
        assert_eq!(s.count(), 100_000);
        assert!(before < 5 * 1024 * 1024, "{before}");
    }

    // REQ: OA-REG-097
    #[test]
    fn the_paced_lines_of_the_summary_match_those_computed_from_the_sorted_records() {
        let updates: Vec<UpdateSample> = (0..500u32)
            .map(|i| sample(u64::from(i * 37 % 300), u64::from(i % 5), i))
            .chain([sample(900, 200, 500), sample(50, 10, 501)])
            .collect();
        let text = UpdateSummary::from_slice(&updates).paced_lines();
        let mut margins: Vec<i64> = updates
            .iter()
            .map(|u| margin_ns(u.late_ns, u.step_ns))
            .collect();
        margins.sort_unstable();
        let at = |p: usize| margins[(margins.len() - 1) * p / 100];
        assert!(text.contains("missed deadlines 1,"), "{text}");
        let want = format!(
            "margin min {} p1 {} p50 {} ms",
            signed_ms(margins[0]),
            signed_ms(at(1)),
            signed_ms(at(50))
        );
        assert!(text.contains(&want), "{want} in {text}");
        assert!(
            text.contains("worst step 900.00 ms at second 500, margin -100.00 ms there"),
            "{text}"
        );
        let slow = updates.iter().filter(|u| u.step_ns > STALL_NS).count();
        assert!(
            text.contains(&format!("steps over 100 ms {slow};")),
            "{text}"
        );
    }
}
