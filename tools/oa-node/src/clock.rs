//! The clock a recording is played by (shell). Every node of a network is given the same time zero and
//! rate, so they are at the same place of the recording at the same moment. It is read from how long
//! the program has run, so a change of the computer's clock does not move it.
//!
//! No setting makes the recording look like the traffic of now: [`Clock::words`] is on every line.

use oa_node_check::machine::date_time;
use std::time::Duration;

const NS_IN_MS: i128 = 1_000_000;

/// Where in the recording a node is.
#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived: one per process
pub struct Clock {
    /// The receipt times of the first and the last cutoff.
    pub first_ns: i64,
    pub last_ns: i64,
    /// Milliseconds from the time zero to the start of the program: below zero before it.
    pub started_ms: i64,
    pub rate: u32,
}

impl Clock {
    /// The time in the recording when the program has run for `up`.
    pub fn at_ns(&self, up: Duration) -> i64 {
        let up = i128::try_from(up.as_nanos()).unwrap_or(i128::MAX / 4);
        let played = (i128::from(self.started_ms) * NS_IN_MS + up) * i128::from(self.rate);
        let at = i128::from(self.first_ns) + played;
        i64::try_from(at).unwrap_or(if at < 0 { i64::MIN } else { i64::MAX })
    }

    /// How long after `up` the recording is at `time_ns`: nothing if it is there or past it.
    pub fn until(&self, time_ns: i64, up: Duration) -> Duration {
        let left = i128::from(time_ns) - i128::from(self.at_ns(up));
        let real = u128::try_from(left)
            .unwrap_or(0)
            .div_ceil(u128::from(self.rate));
        Duration::from_nanos(u64::try_from(real).unwrap_or(u64::MAX))
    }

    /// How long `after_ms` of the node's time take.
    pub fn real(&self, after_ms: u64) -> Duration {
        Duration::from_millis(after_ms) / self.rate
    }

    /// What traffic the node is on: that it is recorded, of when, and how fast it is played.
    pub fn words(&self, up: Duration) -> String {
        let at = self.at_ns(up);
        let date = |ns: i64| date_time(u64::try_from(ns / 1_000_000_000).unwrap_or(0));
        let place = if at < self.first_ns {
            format!("{}, NOT BEGUN", date(self.first_ns))
        } else if at > self.last_ns {
            format!("{}, ENDED", date(self.last_ns))
        } else {
            date(at)
        };
        let speed = match self.rate {
            1 => String::new(),
            rate => format!(", {rate} TIMES AS FAST"),
        };
        format!("RECORDED TRAFFIC OF {place}{speed}, NOT LIVE.")
    }
}
