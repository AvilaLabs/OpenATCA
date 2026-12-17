//! The engine: reports in, one-second cycles out (DIS-40 to DIS-42). It holds no clock of its own
//! beyond the reports' times, so the same input gives the same cycles whatever the pace.

use crate::ca::{Ca, CaStats};
use crate::oaf::Report;
use crate::track::{TrackCounts, Tracker, COAST_MS};

/// Cycle length.
pub const CYCLE_MS: i64 = 1_000;

/// One published track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackOut {
    pub addr: u32,
    pub lat_e7: i64,
    pub lon_e7: i64,
    pub alt_ft: Option<i64>,
    pub ve_mmps: i64,
    pub vn_mmps: i64,
    /// `A` accepted within 5 s, `C` coasting, `G` on the ground.
    pub state: char,
    pub age_ms: i64,
}

/// One open pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairOut {
    pub a: u32,
    pub b: u32,
    pub first_ms: i64,
    pub last_ms: i64,
    pub now: bool,
    pub ttl_first_ms: i64,
}

/// The engine's own part of a cycle's health.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CycleHealth {
    pub confirmed: u64,
    pub tentative: u64,
    pub coasting: u64,
    pub ground: u64,
    pub counts: TrackCounts,
    pub ca: CaStats,
    pub pairs_open: u64,
    /// Alerts held for their identity only: not in conflict, not shown, not listed.
    pub pairs_held: u64,
    pub total_opened: u64,
    pub total_closed: u64,
}

/// One second of output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cycle {
    pub time_ms: i64,
    pub tracks: Vec<TrackOut>,
    pub pairs: Vec<PairOut>,
    pub health: CycleHealth,
}

/// The tracker and the alert with the cycle clock.
#[derive(Default)]
pub struct Engine {
    pub tracker: Tracker,
    pub ca: Ca,
    next_ms: Option<i64>,
    dirty: bool,
    rebases_seen: u64,
}

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }

    /// The engine with the conflict alert's minima set (see `Ca::with_minima`).
    pub fn with_minima(h_min_mm: i64, v_min_mft: i64) -> Option<Self> {
        Some(Self {
            ca: Ca::with_minima(h_min_mm, v_min_mft)?,
            ..Self::default()
        })
    }

    /// Feeds reports in the order they were read. Every cycle whose second has passed is pushed to `out`.
    pub fn feed(&mut self, reports: &[Report], out: &mut Vec<Cycle>) {
        for r in reports {
            if !self.tracker.admit(r) {
                continue;
            }
            if self.tracker.counts.clock_rebases != self.rebases_seen {
                self.rebases_seen = self.tracker.counts.clock_rebases;
                self.next_ms = None;
                self.ca.pairs.clear();
            }
            let next = *self
                .next_ms
                .get_or_insert_with(|| (r.time_ms.div_euclid(CYCLE_MS) + 1) * CYCLE_MS);
            let mut next = next;
            while next < r.time_ms {
                out.push(self.cycle(next));
                next += CYCLE_MS;
            }
            self.next_ms = Some(next);
            self.tracker.offer(r);
            self.dirty = true;
        }
    }

    /// At the end of input: the cycle holding the last reports.
    pub fn finish(&mut self, out: &mut Vec<Cycle>) {
        if let (true, Some(next)) = (self.dirty, self.next_ms) {
            out.push(self.cycle(next));
            self.next_ms = Some(next + CYCLE_MS);
        }
    }

    /// The time of the next cycle, if the engine has seen a report.
    pub fn next_cycle_ms(&self) -> Option<i64> {
        self.next_ms
    }

    fn cycle(&mut self, t: i64) -> Cycle {
        self.dirty = false;
        self.tracker.sweep(t);
        let stats = self.ca.cycle(t, &self.tracker.tracks);
        let mut h = CycleHealth {
            counts: self.tracker.counts,
            ca: stats,
            total_opened: self.ca.total_opened,
            total_closed: self.ca.total_closed,
            ..CycleHealth::default()
        };
        let mut tracks = Vec::new();
        for tr in self.tracker.tracks.values() {
            if !tr.confirmed {
                h.tentative += 1;
                continue;
            }
            let p = tr.at(t);
            let age = (t - tr.t_ms).max(0);
            let state = if tr.ground {
                h.ground += 1;
                'G'
            } else if age >= COAST_MS {
                h.coasting += 1;
                'C'
            } else {
                'A'
            };
            h.confirmed += 1;
            tracks.push(TrackOut {
                addr: tr.addr,
                lat_e7: p.lat_e7,
                lon_e7: p.lon_e7,
                alt_ft: p.alt_mft.map(|a| (a + 500).div_euclid(1000)),
                ve_mmps: tr.ve_mmps,
                vn_mmps: tr.vn_mmps,
                state,
                age_ms: age,
            });
        }
        let pairs: Vec<PairOut> = self
            .ca
            .pairs
            .iter()
            .filter(|(_, p)| Ca::shown(p, t))
            .map(|(&(a, b), p)| PairOut {
                a,
                b,
                first_ms: p.first_ms,
                last_ms: p.last_ms,
                now: p.now,
                ttl_first_ms: p.ttl_first_ms,
            })
            .collect();
        h.pairs_open = pairs.len() as u64;
        h.pairs_held = self.ca.pairs.len() as u64 - h.pairs_open;
        Cycle {
            time_ms: t,
            tracks,
            pairs,
            health: h,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn rep(addr: u32, t_ms: i64, lon_e7: i32) -> Report {
        Report {
            addr,
            lat_e7: 300_000_000,
            lon_e7,
            baro_ft: Some(35_000),
            vrate_fpm: Some(0),
            time_ms: t_ms,
            gs_tenth_kt: Some(0),
            track_tenth: Some(0),
            stale: false,
            ground: false,
            source: 0,
            nic: Some(8),
            nac_p: Some(11),
            nac_v: Some(4),
            squawk: None,
        }
    }

    // Derivation: reports at 100 ms and 1,100 ms put the first cycle at 1,000 ms (the first whole
    // second after the first report) when the second report arrives, and the cycle holds the first
    // report only; the last cycle comes out at the end of input and holds both.
    // REQ: OA-DIS-010
    #[test]
    fn cycles_fall_on_whole_seconds_and_hold_reports_up_to_them() {
        let mut e = Engine::new();
        let mut out = Vec::new();
        e.feed(
            &[rep(1, 100, -820_000_000), rep(1, 1_100, -820_000_000)],
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].time_ms, 1_000);
        assert_eq!(out[0].health.tentative, 1);
        assert!(out[0].tracks.is_empty());
        e.finish(&mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].time_ms, 2_000);
        assert_eq!(out[1].tracks.len(), 1);
        assert_eq!(out[1].tracks[0].state, 'A');
    }

    // Derivation: a report exactly on a boundary (2,000 ms) belongs to that second's cycle.
    // REQ: OA-DIS-010
    #[test]
    fn a_report_on_the_boundary_is_in_that_cycle() {
        let mut e = Engine::new();
        let mut out = Vec::new();
        e.feed(
            &[
                rep(1, 500, -820_000_000),
                rep(1, 1_000, -820_000_000),
                rep(2, 1_001, -820_000_000),
            ],
            &mut out,
        );
        assert_eq!(out.len(), 1);
        e.feed(&[rep(2, 2_500, -820_000_000)], &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].time_ms, 1_000);
        assert_eq!(out[0].tracks.len(), 1);
    }

    // Derivation: a gap of 10 s with no reports still gives a cycle every second, with the track
    // coasting from 5 s after its last report (accepted at 1 s) and gone at 61 s.
    // REQ: OA-DIS-010
    #[test]
    fn a_silent_input_keeps_publishing_coasting_tracks() {
        let mut e = Engine::new();
        let mut out = Vec::new();
        e.feed(
            &[
                rep(1, 0, -820_000_000),
                rep(1, 1_000, -820_000_000),
                rep(9, 12_000, -810_000_000),
            ],
            &mut out,
        );
        let states: Vec<char> = out
            .iter()
            .filter(|c| !c.tracks.is_empty())
            .map(|c| c.tracks[0].state)
            .collect();
        assert_eq!(out.len(), 11);
        assert_eq!(states.first(), Some(&'A'));
        assert_eq!(states.last(), Some(&'C'));
        let mut out2 = Vec::new();
        e.feed(&[rep(9, 100_000, -810_000_000)], &mut out2);
        let gone = out2.iter().find(|c| c.time_ms == 61_000).unwrap();
        assert!(gone.tracks.iter().all(|t| t.addr != 1));
        let held = out2.iter().find(|c| c.time_ms == 60_000).unwrap();
        assert!(held.tracks.iter().any(|t| t.addr == 1));
    }

    // Derivation: the cycles of the same reports are the same however they are cut into calls.
    // REQ: OA-DIS-010
    #[test]
    fn the_output_does_not_depend_on_how_the_input_is_cut() {
        let reports: Vec<Report> = (0..30)
            .map(|i| rep(1 + i % 3, i64::from(i) * 700, -820_000_000 + i as i32))
            .collect();
        let mut a = Engine::new();
        let mut out_a = Vec::new();
        a.feed(&reports, &mut out_a);
        a.finish(&mut out_a);
        let mut b = Engine::new();
        let mut out_b = Vec::new();
        for r in &reports {
            b.feed(std::slice::from_ref(r), &mut out_b);
        }
        b.finish(&mut out_b);
        assert_eq!(out_a, out_b);
    }

    // Derivation: an alert that left conflict at 10,000 ms is listed as a pair until 12,999 ms and
    // from 13,000 ms it is only held (counted in pairs_held, not listed, not in pairs_open); it is
    // dropped altogether 120 s after its last cycle in conflict.
    // REQ: OA-DIS-022
    #[test]
    fn a_held_alert_is_counted_and_not_listed() {
        use crate::ca::Pair;
        let mut e = Engine::new();
        e.ca.pairs.insert(
            (1, 2),
            Pair {
                first_ms: 4_000,
                last_ms: 10_000,
                now: false,
                ttl_first_ms: 0,
            },
        );
        let c = e.cycle(12_000);
        assert_eq!(
            (c.pairs.len(), c.health.pairs_open, c.health.pairs_held),
            (1, 1, 0)
        );
        let c = e.cycle(13_000);
        assert_eq!(
            (c.pairs.len(), c.health.pairs_open, c.health.pairs_held),
            (0, 0, 1)
        );
        let c = e.cycle(129_999);
        assert_eq!(c.health.pairs_held, 1);
        let c = e.cycle(130_000);
        assert_eq!((c.health.pairs_held, c.health.pairs_open), (0, 0));
    }

    // Derivation: the engine made with minima carries them to its alert; out of range it is refused.
    // REQ: OA-DIS-023
    #[test]
    fn an_engine_takes_the_minima_of_a_run() {
        let e = Engine::with_minima(1_300_000, 300_000).unwrap();
        assert_eq!((e.ca.h_min_mm, e.ca.v_min_mft), (1_300_000, 300_000));
        assert!(Engine::with_minima(1, 300_000).is_none());
    }
}
