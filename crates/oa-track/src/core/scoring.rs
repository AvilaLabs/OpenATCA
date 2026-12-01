//! Pure interval based scoring configuration shared with offline consumers.

use crate::core::params::NS_PER_S;
use crate::core::types::{Measurement, TrackerConfig};

/// The scoring run drops a track after the same gap that starts a new truth leg.
pub const SCORE_DROP_AFTER_NS: i64 = oa_truth::core::types::LEG_GAP_MS * 1_000_000;
/// Output rows reserved by an offline scoring run.
pub const SCORE_OUT_CAPACITY: usize = 1 << 20;
const MAX_INTERVAL_NS: i64 = 120 * NS_PER_S;

/// Distribution of intervals between consecutive measurements for one aircraft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntervalStats {
    pub n: u64,
    pub p50_ns: i64,
    pub p90_ns: i64,
    pub p99_ns: i64,
}

/// Measures positive same-aircraft gaps up to two minutes, returning `None` when empty.
pub fn interval_stats(meas: &[Measurement]) -> Option<IntervalStats> {
    let mut by: Vec<(u32, i64)> = meas.iter().map(|m| (m.addr, m.toa_ns)).collect();
    by.sort_unstable();
    let mut d: Vec<i64> = by
        .windows(2)
        .filter_map(|w| match (w.first(), w.get(1)) {
            (Some(a), Some(b)) if a.0 == b.0 => Some(b.1.saturating_sub(a.1)),
            _ => None,
        })
        .filter(|&x| x > 0 && x <= MAX_INTERVAL_NS)
        .collect();
    if d.is_empty() {
        return None;
    }
    d.sort_unstable();
    let at = |p: usize| {
        let k = (p * d.len()).div_ceil(100).clamp(1, d.len());
        d.get(k - 1).copied().unwrap_or(0)
    };
    Some(IntervalStats {
        n: d.len() as u64,
        p50_ns: at(50),
        p90_ns: at(90),
        p99_ns: at(99),
    })
}

/// Sets expected/initiation intervals from a measured distribution and keeps scoring limits.
pub fn scoring_config(base: &TrackerConfig, iv: &IntervalStats) -> TrackerConfig {
    TrackerConfig {
        expected_interval_ns: i64::max(iv.p50_ns, NS_PER_S),
        init_interval_ns: i64::max(iv.p90_ns, NS_PER_S),
        init_confirm_window_ns: i64::from(base.init_n)
            .saturating_mul(i64::max(iv.p90_ns, NS_PER_S)),
        drop_after_ns: SCORE_DROP_AFTER_NS,
        out_capacity: SCORE_OUT_CAPACITY,
        ..*base
    }
}
