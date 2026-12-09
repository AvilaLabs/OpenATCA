//! A full candidate table keeps every pair with a backed track before any pair of two unbacked
//! tracks, and takes the unbacked pairs in a rotation across cycles (OA-CA-073). Every
//! configuration value below is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use alloc::vec::Vec;

use oa_safety::net::{state_table_new, NetReport};

use crate::cycle_equiv::config;
use crate::types::{CaTrack, AIRBORNE, F_UNBACKED, NO_REPORT_RATE};
use crate::{
    alert_log_clear, alert_log_new, ca_cycle, ca_new, event_log_clear, event_log_new, CaState,
};

const S: i64 = 1_000_000_000;

/// A still aircraft at 9,000 ft, `n` hundredths of a degree east of the origin, so that every pair
/// of the set is a candidate.
fn still(addr: u32, n: u32, unbacked: bool) -> CaTrack {
    CaTrack {
        lat_deg: 40.0,
        lon_deg: -90.0 + f64::from(n) * 0.001,
        addr,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 50.0,
        alt_ft: 9_000.0,
        vrate_fpm: 0.0,
        flags: if unbacked { F_UNBACKED } else { 0 },
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: NO_REPORT_RATE,
    }
}

struct Run {
    st: CaState,
    alerts: crate::AlertLog,
    events: crate::EventLog,
    net: oa_safety::net::StateTable,
    t: i64,
}

impl Run {
    fn new(room: usize) -> Self {
        let mut c = config();
        c.max_candidates = room;
        c.eval_budget = room;
        let st = ca_new(&c).unwrap();
        Run {
            st,
            alerts: alert_log_new(64).unwrap(),
            events: event_log_new(64).unwrap(),
            net: state_table_new(10 * S, S).unwrap(),
            t: 0,
        }
    }

    /// One cycle: the report, the pairs it kept as `(backed, key)`, and its drops.
    fn cycle(&mut self, rows: &[CaTrack]) -> (NetReport, Vec<(bool, u64)>, u64) {
        self.t += S;
        alert_log_clear(&mut self.alerts);
        event_log_clear(&mut self.events);
        let out = ca_cycle(
            &mut self.st,
            self.t,
            rows,
            &mut self.alerts,
            &mut self.events,
            &mut self.net,
        );
        let kept = self
            .st
            .cands
            .iter()
            .map(|c| {
                let (a, b) = (rows[c.i as usize].addr, rows[c.j as usize].addr);
                (c.rank == 0, u64::from(a) << 32 | u64::from(b))
            })
            .collect();
        (out.report, kept, out.stats.candidates_dropped)
    }
}

// Two backed and three unbacked tracks: 7 pairs have a backed track and 3 are unbacked only. With
// room for 8 pairs, all 7 backed pairs are kept every cycle and one unbacked pair is taken a
// cycle, so each of the 3 is evaluated within ceil(3 / 1) = 3 cycles, and the net is degraded for
// as long as pairs are left out.
// REQ: OA-CA-073
#[test]
fn backed_pairs_are_never_dropped_and_every_unbacked_pair_is_taken_within_its_wait() {
    let rows = [
        still(1, 0, false),
        still(2, 1, false),
        still(3, 2, true),
        still(4, 3, true),
        still(5, 4, true),
    ];
    let mut run = Run::new(8);
    let mut taken: Vec<u64> = Vec::new();
    for cycle in 1..=3 {
        let (report, kept, dropped) = run.cycle(&rows);
        assert_eq!(
            kept.iter().filter(|(backed, _)| *backed).count(),
            7,
            "{cycle}"
        );
        assert_eq!(kept.len(), 8, "{cycle}");
        assert_eq!(dropped, 2, "{cycle}");
        assert!(
            matches!(report, NetReport::Degraded { count, .. } if count == 2),
            "{cycle}: {report:?}"
        );
        taken.extend(
            kept.iter()
                .filter(|(backed, _)| !*backed)
                .map(|(_, key)| *key),
        );
    }
    taken.sort_unstable();
    taken.dedup();
    assert_eq!(taken.len(), 3, "{taken:?}");
}

// With room for every pair nothing is dropped, the net is not degraded, and the rotation cursor is
// left alone: the flood is over and the picture is whole again.
// REQ: OA-CA-073
#[test]
fn the_degraded_state_clears_when_the_pairs_fit_again() {
    let rows = [
        still(1, 0, false),
        still(2, 1, false),
        still(3, 2, true),
        still(4, 3, true),
        still(5, 4, true),
    ];
    let mut run = Run::new(8);
    assert!(matches!(run.cycle(&rows).0, NetReport::Degraded { .. }));
    let cursor = run.st.rot;
    assert_ne!(cursor, 0);
    let (report, kept, dropped) = run.cycle(&rows[..4]);
    assert_eq!((dropped, kept.len()), (0, 6));
    assert!(matches!(report, NetReport::Running), "{report:?}");
    assert_eq!(run.st.rot, cursor);
}

// A full table of backed pairs alone leaves no room for an unbacked one, which is the rule's cost:
// the cursor stays and the pairs wait until the backed ones fit.
// REQ: OA-CA-073
#[test]
fn a_table_full_of_backed_pairs_takes_no_unbacked_pair_and_keeps_the_cursor() {
    let rows = [
        still(1, 0, false),
        still(2, 1, false),
        still(3, 2, false),
        still(4, 3, true),
        still(5, 4, true),
    ];
    let mut run = Run::new(9);
    let (_, kept, dropped) = run.cycle(&rows);
    assert_eq!(kept.iter().filter(|(backed, _)| !*backed).count(), 0);
    assert_eq!((kept.len(), dropped), (9, 1));
    assert_eq!(run.st.rot, 0);
}

// Timing aid for the flood on the scale profile (release, `--ignored --nocapture`).
#[test]
#[ignore = "timing aid"]
fn time_a_flood_cycle() {
    let n = 12_000u32;
    let mut c = config();
    c.max_tracks = 12_288;
    c.max_open = 32_768;
    c.max_candidates = 140_000;
    c.eval_budget = 140_000;
    c.work_budget = 1_572_864;
    let mut st = ca_new(&c).unwrap();
    let mut alerts = alert_log_new(32_768).unwrap();
    let mut events = event_log_new(4_096).unwrap();
    let mut net = state_table_new(10 * S, S).unwrap();
    let rows: Vec<CaTrack> = (0..n).map(|k| still(k + 1, k % 4, true)).collect();
    for cycle in 1..=3 {
        alert_log_clear(&mut alerts);
        event_log_clear(&mut events);
        let t = std::time::Instant::now();
        let out = ca_cycle(
            &mut st,
            cycle * S,
            &rows,
            &mut alerts,
            &mut events,
            &mut net,
        );
        std::eprintln!(
            "cycle {cycle}: {} ms, candidates {} dropped {} evaluated {} grid_work {}",
            t.elapsed().as_millis(),
            out.stats.candidates,
            out.stats.candidates_dropped,
            out.stats.evaluated,
            out.stats.grid_work
        );
    }
}
