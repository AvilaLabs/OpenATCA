//! Conflict-alert area inhibits over a recorded clip (row w4-28): which alerts the areas of a file
//! hide, for how long, and how often a hidden alert is shown again. A measurement; it gates nothing.

use oa_ca::{Alert, AF_SUPPRESSED};
use std::collections::BTreeMap;

/// One rectangle to inhibit: its corners south-west and north-east, 1e-7 degree, and its band, feet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InhibitBox {
    pub south_west: (i32, i32),
    pub north_east: (i32, i32),
    pub band_ft: (i32, i32),
}

/// Reads one rectangle a line, as whole numbers separated by spaces: south, west, north and east in
/// 1e-7 degree, then floor and ceiling in feet.
pub fn parse_boxes(text: &str) -> Result<Vec<InhibitBox>, String> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let bad = || format!("inhibit area: {line}");
        let numbers: Vec<i32> = line
            .split_whitespace()
            .map(|word| word.parse().ok())
            .collect::<Option<_>>()
            .ok_or_else(bad)?;
        let [south, west, north, east, floor, ceiling] = numbers[..] else {
            return Err(bad());
        };
        out.push(InhibitBox {
            south_west: (south, west),
            north_east: (north, east),
            band_ft: (floor, ceiling),
        });
    }
    Ok(out)
}

/// The seconds an alert was hidden and shown, as runs in turn, the first one hidden or not.
#[derive(Clone, Debug, Default)]
struct Runs {
    hidden_first: bool,
    seconds: Vec<u32>,
}

/// What the areas did to each alert, by its pair and start.
#[derive(Debug, Default)]
pub struct HiddenRuns {
    alerts: BTreeMap<(i64, u32, u32), Runs>,
}

impl HiddenRuns {
    /// Takes every alert of one frame whose pair was in conflict in it.
    pub fn frame(&mut self, time_ns: i64, open: &[Alert]) {
        for alert in open.iter().filter(|a| a.end_ns == time_ns) {
            let hidden = alert.flags & AF_SUPPRESSED != 0;
            let runs = self
                .alerts
                .entry((alert.start_ns, alert.addr_a, alert.addr_b))
                .or_insert_with(|| Runs {
                    hidden_first: hidden,
                    seconds: Vec::new(),
                });
            // Runs alternate, so an odd number of them ends as it began.
            let last_hidden = runs.hidden_first == (runs.seconds.len() % 2 == 1);
            match runs.seconds.last_mut() {
                Some(seconds) if last_hidden == hidden => *seconds += 1,
                _ => runs.seconds.push(1),
            }
        }
    }

    /// The counts, then a line for each alert that was hidden at some cycle and shown at another:
    /// its first second and its runs, `h` hidden and `s` shown. It names no aircraft.
    pub fn report(&self) -> String {
        let (mut never, mut always, mut hidden_s, mut shown_s) = (0u32, 0u32, 0u64, 0u64);
        let (mut mixed, mut again) = (String::new(), 0usize);
        for (&(start_ns, _, _), runs) in &self.alerts {
            let mut words = String::new();
            for (at, &seconds) in runs.seconds.iter().enumerate() {
                let hidden = runs.hidden_first == (at % 2 == 0);
                if hidden {
                    hidden_s += u64::from(seconds);
                } else {
                    shown_s += u64::from(seconds);
                    again += usize::from(at > 0);
                }
                words.push_str(&format!(" {}{seconds}", if hidden { 'h' } else { 's' }));
            }
            match (runs.seconds.len(), runs.hidden_first) {
                (1, true) => always += 1,
                (1, false) => never += 1,
                _ => mixed.push_str(&format!(
                    "inhibit runs\t{}{words}\n",
                    start_ns / 1_000_000_000
                )),
            }
        }
        format!(
            "area inhibits: alerts {}, never hidden {never}, hidden for their whole life {always}, times shown again {again}, seconds in conflict hidden {hidden_s} and shown {shown_s}\n{mixed}",
            self.alerts.len()
        )
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    // REQ: OA-REG-084
    #[test]
    fn an_area_line_has_six_numbers_and_any_other_is_refused() {
        let boxes =
            parse_boxes("410000000 -885000000 420000000 -875000000 23000 35000\n\n").unwrap();
        assert_eq!(
            boxes,
            [InhibitBox {
                south_west: (410_000_000, -885_000_000),
                north_east: (420_000_000, -875_000_000),
                band_ft: (23_000, 35_000),
            }]
        );
        for bad in [
            "41 -88 42 -87 0",
            "41 -88 42 -87 0 1 2",
            "41 -88 42 -87 0 x",
            "41.5 -88 42 -87 0 1",
        ] {
            assert!(parse_boxes(bad).is_err(), "{bad}");
        }
    }
}
