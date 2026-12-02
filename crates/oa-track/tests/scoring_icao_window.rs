//! Truth scoring of track initiation with and without the ICAO confirmation window (OA-TRK-011):
//! synthetic aircraft with known addresses, reported at a fixed or a sparse cadence, with garbled
//! addresses and a shared address mixed in. False tracks (a confirmed track of an address that no
//! aircraft has), missed aircraft (an address that never confirmed) and the time to confirm are
//! scored for the plain 20 s window and for the window extended to the 60 s drop age. The bar is
//! no more false tracks and no more missed aircraft with the extension.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_flush, tracker_log, tracker_new, tracker_update, Measurement,
    TrackerConfig, M_HAS_VEL,
};
use std::collections::BTreeSet;

const S: i64 = 1_000_000_000;

#[derive(Clone, Copy)]
struct Scenario {
    name: &'static str,
    aircraft: usize,
    /// Seconds between reports of an aircraft: drawn between these for each aircraft.
    interval_s: (f64, f64),
    duration_s: f64,
    /// Chance of a report being a second report under a random wrong address.
    garble: f64,
    /// Two aircraft share the first address.
    shared: bool,
    /// Chance a report carries no velocity.
    no_velocity: f64,
    /// Share of the aircraft whose corrupted messages decode, again and again, to one wrong
    /// address of their own (a repeated ghost on the aircraft's real track).
    ghost_aircraft: f64,
}

#[derive(Debug, Default, PartialEq)]
struct Score {
    false_tracks: usize,
    missed: usize,
    confirm_s: f64,
    confirmed: usize,
}

/// The reports in time order, the true addresses, each one's first report time, and the number of
/// aircraft with a ghost address.
type World = (Vec<Measurement>, BTreeSet<u32>, Vec<(u32, i64)>, usize);

fn world(sc: &Scenario, seed: u64) -> World {
    let f = frame0();
    let mut rng = Rng(seed);
    let mut ms = Vec::new();
    let mut truth_addrs = BTreeSet::new();
    let mut first = Vec::new();
    let mut ghosts = 0;
    for i in 0..sc.aircraft {
        let addr = if sc.shared && i == 1 {
            0xA0_0000
        } else {
            0xA0_0000 + i as u32
        };
        truth_addrs.insert(addr);
        let (e0, n0) = (
            (rng.uniform() - 0.5) * 200_000.0,
            (rng.uniform() - 0.5) * 200_000.0,
        );
        let speed = 100.0 + 150.0 * rng.uniform();
        let heading = 2.0 * std::f64::consts::PI * rng.uniform();
        let (ve, vn) = (speed * heading.sin(), speed * heading.cos());
        let ghost = (rng.uniform() < sc.ghost_aircraft).then_some(0xB0_0000 + i as u32);
        ghosts += usize::from(ghost.is_some());
        let interval = sc.interval_s.0 + (sc.interval_s.1 - sc.interval_s.0) * rng.uniform();
        let mut t = rng.uniform() * interval;
        let mut seen = false;
        while t < sc.duration_s {
            let tr = Truth {
                e: e0 + ve * t,
                n: n0 + vn * t,
                ve,
                vn,
                alt_ft: 20_000.0 + 100.0 * i as f64,
                vrate_fpm: 0.0,
            };
            let mut m = measure(&f, addr, t, &tr, 10.0, Some(3.0), true, &mut rng);
            if rng.uniform() < sc.no_velocity {
                m.flags &= !M_HAS_VEL;
            }
            if !seen {
                first.push((addr, m.toa_ns));
                seen = true;
            }
            ms.push(m);
            if let (Some(g), true) = (ghost, rng.uniform() < 0.3) {
                let mut gm = m;
                gm.addr = g;
                ms.push(gm);
            }
            if rng.uniform() < sc.garble {
                let mut g = m;
                g.addr = (rng.uniform() * 16_777_216.0) as u32 & 0x00FF_FFFF;
                if !truth_addrs.contains(&g.addr) && g.addr != 0 {
                    ms.push(g);
                }
            }
            t += interval * (0.8 + 0.4 * rng.uniform());
        }
    }
    ms.sort_by_key(|m| m.toa_ns);
    (ms, truth_addrs, first, ghosts)
}

fn score(cfg: &TrackerConfig, sc: &Scenario, seed: u64) -> Score {
    let (ms, truth, first, _) = world(sc, seed);
    let mut t = tracker_new(cfg).unwrap();
    let mut out = output_new(1 << 20);
    for m in &ms {
        tracker_update(&mut t, m, &mut out);
        if out.t_ns.len() > (1 << 19) {
            clear(&mut out);
        }
    }
    tracker_flush(&mut t, (sc.duration_s as i64 + 300) * S, &mut out);
    let lg = tracker_log(&t);
    let mut s = Score::default();
    let mut confirmed_addrs = BTreeSet::new();
    for i in 0..lg.addr.len() {
        if lg.confirmed_ns[i] == i64::MIN {
            continue;
        }
        if truth.contains(&lg.addr[i]) {
            confirmed_addrs.insert(lg.addr[i]);
        } else {
            s.false_tracks += 1;
        }
    }
    s.missed = truth.difference(&confirmed_addrs).count();
    for (addr, t0) in first {
        let c = (0..lg.addr.len())
            .filter(|&i| lg.addr[i] == addr && lg.confirmed_ns[i] != i64::MIN)
            .map(|i| lg.confirmed_ns[i])
            .min();
        if let Some(c) = c {
            s.confirm_s += (c - t0) as f64 / 1e9;
            s.confirmed += 1;
        }
    }
    s
}

// Derivation: the extension only lets a second report of an ICAO address that is 20 to 60 s after
// the first confirm a track, and only when the pair is plausible, so across the standard cadences
// (1 s, 5 s), the sparse reporters (20 to 60 s), garbled addresses and a shared address the false
// tracks must not rise (garbled addresses are unique, so none repeats within a minute), the missed
// aircraft must not rise, and the time to confirm must not rise where the same aircraft confirmed. The table is printed.
// REQ: OA-TRK-011, OA-TRK-418
#[test]
fn the_icao_window_does_not_add_false_tracks_and_does_not_lose_aircraft() {
    let scenarios = [
        Scenario {
            name: "standard 1 s",
            aircraft: 30,
            interval_s: (1.0, 1.0),
            duration_s: 180.0,
            garble: 0.02,
            shared: false,
            no_velocity: 0.3,
            ghost_aircraft: 0.0,
        },
        Scenario {
            name: "standard 5 s",
            aircraft: 30,
            interval_s: (4.0, 8.0),
            duration_s: 300.0,
            garble: 0.02,
            shared: false,
            no_velocity: 0.3,
            ghost_aircraft: 0.0,
        },
        Scenario {
            name: "sparse 20-60 s",
            aircraft: 60,
            interval_s: (20.0, 60.0),
            duration_s: 900.0,
            garble: 0.05,
            shared: false,
            no_velocity: 0.5,
            ghost_aircraft: 0.0,
        },
        Scenario {
            name: "sparse, shared address",
            aircraft: 60,
            interval_s: (20.0, 60.0),
            duration_s: 900.0,
            garble: 0.05,
            shared: true,
            no_velocity: 0.5,
            ghost_aircraft: 0.0,
        },
    ];
    let before = TrackerConfig {
        init_confirm_window_ns: 20 * S,
        init_confirm_window_icao_ns: 20 * S,
        ..big_config()
    };
    let after = TrackerConfig {
        init_confirm_window_ns: 20 * S,
        init_confirm_window_icao_ns: 60 * S,
        ..big_config()
    };
    let (mut before_miss, mut after_miss) = (0, 0);
    for sc in &scenarios {
        let (mut b, mut a) = (Score::default(), Score::default());
        for seed in 1..=5u64 {
            let (sb, sa) = (score(&before, sc, seed), score(&after, sc, seed));
            b.false_tracks += sb.false_tracks;
            b.missed += sb.missed;
            b.confirm_s += sb.confirm_s;
            b.confirmed += sb.confirmed;
            a.false_tracks += sa.false_tracks;
            a.missed += sa.missed;
            a.confirm_s += sa.confirm_s;
            a.confirmed += sa.confirmed;
        }
        let mean = |s: &Score| s.confirm_s / s.confirmed.max(1) as f64;
        println!(
            "{:<24} false {:>3} -> {:>3}  missed {:>3} -> {:>3}  confirmed {:>3} -> {:>3}  mean time to confirm {:.1} s -> {:.1} s",
            sc.name,
            b.false_tracks,
            a.false_tracks,
            b.missed,
            a.missed,
            b.confirmed,
            a.confirmed,
            mean(&b),
            mean(&a)
        );
        assert!(
            a.false_tracks <= b.false_tracks,
            "{}: false tracks rose",
            sc.name
        );
        assert!(a.missed <= b.missed, "{}: missed aircraft rose", sc.name);
        // The mean is over the aircraft that confirmed, so it compares only where both confirmed
        // the same number (the extension confirming more can only raise it).
        if a.confirmed == b.confirmed {
            assert!(
                mean(&a) <= mean(&b) + 1e-9,
                "{}: time to confirm rose",
                sc.name
            );
        }
        before_miss += b.missed;
        after_miss += a.missed;
    }
    assert!(after_miss <= before_miss);
}

// Derivation: an aircraft whose corrupted messages decode again and again to one wrong address of
// its own puts that address on its real track at 30 % of its reports. With the plain window a
// reporter faster than 20 s confirms the ghost as a track already; the longer window alone would
// add the ghosts of the reporters at 20 to 60 s (measured before the guard: 7 false tracks became
// 107 for 111 sparse ghosts). The guard refuses the extension for a pair that lies on the
// predicted position of a confirmed track of another address: the real aircraft, when it has one.
// The bar: no more false tracks, no more missed aircraft than with the plain window.
// REQ: OA-TRK-011, OA-TRK-418
#[test]
fn a_repeated_ghost_address_adds_no_false_track_with_the_icao_window() {
    let before = TrackerConfig {
        init_confirm_window_ns: 20 * S,
        init_confirm_window_icao_ns: 20 * S,
        ..big_config()
    };
    let after = TrackerConfig {
        init_confirm_window_icao_ns: 60 * S,
        ..before
    };
    let scenarios = [
        Scenario {
            name: "5 s, 30 % ghosts",
            aircraft: 30,
            interval_s: (4.0, 8.0),
            duration_s: 300.0,
            garble: 0.0,
            shared: false,
            no_velocity: 0.3,
            ghost_aircraft: 0.3,
        },
        Scenario {
            name: "sparse, 30 % ghosts",
            aircraft: 60,
            interval_s: (20.0, 60.0),
            duration_s: 900.0,
            garble: 0.0,
            shared: false,
            no_velocity: 0.5,
            ghost_aircraft: 0.3,
        },
    ];
    let mut measured = Vec::new();
    for sc in &scenarios {
        let (mut b, mut a, mut ghosts) = (0, 0, 0);
        let (mut miss_b, mut miss_a) = (0, 0);
        for seed in 1..=5u64 {
            let (sb, sa) = (score(&before, sc, seed), score(&after, sc, seed));
            (b, a) = (b + sb.false_tracks, a + sa.false_tracks);
            (miss_b, miss_a) = (miss_b + sb.missed, miss_a + sa.missed);
            ghosts += world(sc, seed).3;
        }
        assert!(a <= b && miss_a <= miss_b, "{}", sc.name);
        measured.push((ghosts, [b, a], [miss_b, miss_a]));
        println!(
            "{:<22} ghost aircraft {ghosts:>3}  false tracks {b:>3} -> {a:>3}  missed {miss_b:>3} -> {miss_a:>3}",
            sc.name
        );
    }
    // Measured with the guard: the dense reporters are unchanged (their ghosts are tracks already
    // under the plain window); on the sparse ones one false track fewer (7 to 6; a ghost whose pair the
    // guard refuses) and 299 of the 300 sparse aircraft the plain window missed found.
    assert_eq!(measured, [(42, [52, 52], [0, 0]), (111, [7, 6], [300, 1])]);
}
