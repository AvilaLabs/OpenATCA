//! The network profile leaves out of a radar's association the tracks that cannot reach any of its
//! plots (`tracks_at_within`). The reference is the same run with the filter off (`prefilter_off`):
//! the output, the assignment log and the tracker's counters must be equal.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[path = "../../../tests/network_world/mod.rs"]
mod network_world;

use super::*;
use crate::shell::tracker::tracker_live;
use network_world::{
    big_output, boundary_pairs, crossing, drive, network_fusion, world, world_plots, Flight, World,
};
use oa_sensorsim::prng::Rng;

/// What a run leaves: everything a consumer of the fusion layer reads.
type Result3 = (TrackOutput, AssignLog, TrackerStats, Vec<(u32, i64)>);

fn run(w: &World, plots: &[Vec<RadarPlot>], t_end_s: i64, prefilter_off: bool) -> (Result3, u64) {
    let mut f = network_fusion(&w.sites, true, 16_384);
    f.prefilter_off = prefilter_off;
    let mut out = big_output();
    drive(&mut f, w, plots, t_end_s, &mut out);
    let r = (
        out,
        fusion_assign_log(&f).clone(),
        *fusion_tracker_stats(&f),
        tracker_live(fusion_tracker(&f)),
    );
    (r, fusion_stats(&f).tracks_at_sum)
}

fn assert_same(w: &World, flights: &[Flight], t_end_s: i64) {
    let (plots, _) = world_plots(w, flights, &|_, _| false);
    let (filtered, kept) = run(w, &plots, t_end_s, false);
    let (reference, all) = run(w, &plots, t_end_s, true);
    assert!(filtered.0 == reference.0, "track output differs");
    assert!(filtered.1 == reference.1, "assignment log differs");
    assert!(filtered.2 == reference.2, "tracker counters differ");
    assert_eq!(filtered.3, reference.3);
    assert!(!filtered.3.is_empty());
    assert!(
        kept < all,
        "the filter left no track out ({kept} of {all} forecast)"
    );
}

// REQ: OA-TRK-291
#[test]
fn the_range_prefilter_changes_nothing_on_the_crossing_flights_at_120_sites() {
    let w = world(120, 12);
    let flights: Vec<Flight> = boundary_pairs(&w, 12)
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| crossing(&w, a, b, 10_000 + 3_000 * (k % 7) as i32, 220.0, 20_000.0))
        .collect();
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    assert_same(&w, &flights, t_end);
}

// REQ: OA-TRK-291
#[test]
fn the_range_prefilter_changes_nothing_on_the_crossing_flights_at_543_sites() {
    let w = world(543, 24);
    let flights: Vec<Flight> = boundary_pairs(&w, 24)
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| crossing(&w, a, b, 10_000 + 3_000 * (k % 7) as i32, 220.0, 20_000.0))
        .collect();
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    assert_same(&w, &flights, t_end);
}

// REQ: OA-TRK-291
#[test]
fn the_range_prefilter_changes_nothing_on_a_dense_random_sky() {
    // 160 aircraft at random places and velocities (each component within 300 m/s, GUESS: a
    // little above the cruise range) over the 120-site grid, 20 to 160 s of flying.
    let w = world(120, 12);
    let mut rng = Rng::from_seed(0xD3_5E);
    let span = 12.0 * network_world::SPACING_M;
    let flights: Vec<Flight> = (0..160)
        .map(|k| Flight {
            x0: (rng.unit() - 0.5) * span * 0.6,
            y0: (rng.unit() - 0.5) * span * 0.6 * 10.0 / 12.0,
            vx: (rng.unit() - 0.5) * 600.0,
            vy: (rng.unit() - 0.5) * 600.0,
            alt_ft: 5_000 + 1_000 * (k % 35) as i32,
            t0_s: 20.0,
            t1_s: 160.0,
        })
        .collect();
    assert_same(&w, &flights, 165);
}
