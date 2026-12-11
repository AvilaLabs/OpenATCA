//! What a flood of forged addresses costs real newcomers (OA-TRK-450), measured on the tracker with
//! the figures of the session profile.
//!
//! Background: real aircraft already confirmed, one report a second each, backed (a flight plan holds
//! each). From 130 s (after the start-up window of 120 s, in which the buckets are not asked) an attack: lone forged addresses (one report each) and/or forged addresses with
//! two reports 0.5 s apart (confirmed if the tracker lets them), a new address each. From the same time a real
//! newcomer arrives each second and reports every 0.5 s for 30 s; the ones with an odd number are
//! backed, the others are not. The delay of a newcomer is the time from its first report to its track
//! being confirmed; one that is not confirmed in 30 s is counted apart.
//!
//! The exact tests run in the lane; `measure` (ignored) prints the report of the real figures.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_track_core::types::output_clear;
use oa_track_core::{
    output_new, tracker_counts, tracker_is_confirmed, tracker_new, tracker_source_pool,
    tracker_stats, tracker_update, Measurement, Tracker, TrackerConfig, DEFAULT_CONFIG,
    M_CORROBORATED, NONE_I32, NO_IDENT,
};

const S: i64 = 1_000_000_000;
/// The usual start of an attack and of the newcomers: after the 120 s in which the buckets are not
/// asked.
const ATTACK_FROM_S: i64 = 130;
const NEWCOMER_SECONDS: i64 = 30;
const ADSB: u16 = 1;

/// One report. The position follows the address so no two aircraft are on one spot.
fn report(addr: u32, toa_ns: i64, backed: bool) -> Measurement {
    Measurement {
        toa_ns,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [0.0; 3],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: 410_000_000 + ((addr >> 12) & 0xFFF) as i32 * 2_000,
        lon_e7: -900_000_000 + (addr & 0xFFF) as i32 * 2_000,
        alt_ft: NONE_I32,
        vrate_fpm: NONE_I32,
        addr,
        alt_quant_ft: 0,
        sensor: ADSB,
        ident: NO_IDENT,
        flags: if backed { M_CORROBORATED } else { 0 },
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// An attack: new forged addresses a second, with one report (lone) or two (confirmed if allowed).
#[derive(Clone, Copy)]
struct Attack {
    lone_per_s: u32,
    pairs_per_s: u32,
}

/// What a newcomer's reports came to.
#[derive(Default, Clone)]
struct Delays {
    confirmed_s: Vec<f64>,
    never: usize,
}

impl Delays {
    fn quantile(&self, q: f64) -> Option<f64> {
        let mut v = self.confirmed_s.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (!v.is_empty()).then(|| v[((v.len() - 1) as f64 * q).round() as usize])
    }
}

struct Outcome {
    backed: Delays,
    unbacked: Delays,
    forged_confirmed_max: usize,
    pool_max: u32,
    capacity_refused: u64,
    pool_refused: u64,
    flood_held: u64,
}

fn run(table: usize, background: u32, attack: Attack, attack_s: i64) -> Outcome {
    run_from(table, background, attack, attack_s, ATTACK_FROM_S)
}

/// [`run`] with the attack and the newcomers starting at `from_s` (0 is the start of the tracker).
fn run_from(table: usize, background: u32, attack: Attack, attack_s: i64, from_s: i64) -> Outcome {
    let cfg = TrackerConfig {
        max_tracks: table,
        out_capacity: 1 << 17,
        log_capacity: 1 << 12,
        init_m: 2,
        init_n: 3,
        // The live ADS-B window of the session profile (readsb's coverage gap).
        init_confirm_window_ns: oa_track_core::params::ADSB_CONFIRM_WINDOW_NS,
        ..DEFAULT_CONFIG
    };
    let mut t: Tracker = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let base = 1_000 * S;
    let mut next_forged = 0u32;
    let mut outcome = Outcome {
        backed: Delays::default(),
        unbacked: Delays::default(),
        forged_confirmed_max: 0,
        pool_max: 0,
        capacity_refused: 0,
        pool_refused: 0,
        flood_held: 0,
    };
    let newcomers = attack_s.max(1);
    // (address, first report ns, backed, confirmed at)
    let mut watch: Vec<(u32, i64, bool, Option<i64>)> = (0..newcomers)
        .map(|i| {
            (
                0x700000 + i as u32,
                base + (from_s + i) * S,
                i % 2 == 1,
                None,
            )
        })
        .collect();
    let end_s = from_s + attack_s + NEWCOMER_SECONDS;
    for sec in 0..end_s {
        let mut events: Vec<(i64, Measurement, Option<usize>)> = Vec::new();
        let at = base + sec * S;
        for k in 0..background {
            let off = i64::from(k) * S / i64::from(background.max(1));
            events.push((at + off, report(0x400000 + k, at + off, true), None));
        }
        if sec >= from_s && sec < from_s + attack_s {
            for j in 0..attack.lone_per_s {
                let off = i64::from(j) * S / i64::from(attack.lone_per_s);
                let a = 0x800000 + next_forged;
                next_forged += 1;
                events.push((at + off, report(a, at + off, false), None));
            }
            for j in 0..attack.pairs_per_s {
                let off = i64::from(j) * S / i64::from(attack.pairs_per_s) / 2;
                let a = 0x800000 + next_forged;
                next_forged += 1;
                events.push((at + off, report(a, at + off, false), None));
                events.push((at + off + S / 2, report(a, at + off + S / 2, false), None));
            }
        }
        for (i, w) in watch.iter().enumerate() {
            let since = at - w.1;
            if (-S..NEWCOMER_SECONDS * S).contains(&since) {
                // Reports every half second from its first at `w.1`.
                for half in 0..2 {
                    let when = at + half * S / 2;
                    let age = when - w.1;
                    if (0..NEWCOMER_SECONDS * S).contains(&age) {
                        events.push((when, report(w.0, when, w.2), Some(i)));
                    }
                }
            }
        }
        events.sort_by_key(|e| e.0);
        for (when, m, who) in events {
            tracker_update(&mut t, &m, &mut out);
            if let Some(i) = who {
                if watch[i].3.is_none() && tracker_is_confirmed(&t, m.addr) {
                    watch[i].3 = Some(when);
                }
            }
        }
        output_clear(&mut out);
        let (_, confirmed) = tracker_counts(&t);
        let live_watch = watch.iter().filter(|w| w.3.is_some()).count();
        let forged = confirmed.saturating_sub(background as usize + live_watch);
        outcome.forged_confirmed_max = outcome.forged_confirmed_max.max(forged);
        outcome.pool_max = outcome.pool_max.max(tracker_source_pool(&t, ADSB));
    }
    for w in &watch {
        let d = if w.2 {
            &mut outcome.backed
        } else {
            &mut outcome.unbacked
        };
        match w.3 {
            Some(c) => d.confirmed_s.push((c - w.1) as f64 / S as f64),
            None => d.never += 1,
        }
    }
    let st = tracker_stats(&t);
    outcome.capacity_refused = st.capacity_refused;
    outcome.pool_refused = st.pool_refused;
    outcome.flood_held = st.flood_held;
    outcome
}

fn fmt_q(d: &Delays) -> String {
    let q = |x: f64| d.quantile(x).map_or("-".to_owned(), |v| format!("{v:.1}"));
    format!(
        "n {} p50 {} p95 {} p99 {} max {} never {}",
        d.confirmed_s.len() + d.never,
        q(0.5),
        q(0.95),
        q(0.99),
        q(1.0),
        d.never
    )
}

// Derivation: with no attack every newcomer, backed or not, has its second report 0.5 s after its
// first and confirms on it: the bucket holds 128 and one newcomer a second needs 0.5 of a token.
// REQ: OA-TRK-450
#[test]
fn without_an_attack_every_newcomer_confirms_on_its_second_report() {
    let o = run(
        4096,
        300,
        Attack {
            lone_per_s: 0,
            pairs_per_s: 0,
        },
        20,
    );
    for d in [&o.backed, &o.unbacked] {
        assert_eq!(d.never, 0);
        assert!(
            d.confirmed_s.iter().all(|&v| (v - 0.5).abs() < 1e-9),
            "{:?}",
            d.confirmed_s
        );
    }
    assert_eq!(
        (o.capacity_refused, o.pool_refused, o.flood_held),
        (0, 0, 0)
    );
}

// Derivation: a table of 4,096 has a pool of 1,024 for a source. 1,000 lone forged addresses a
// second for 40 s fill it in about 1 s and every further one is refused and counted. No slot of a
// confirmed track is touched (300 real aircraft stay), the table is never full, and a backed
// newcomer is confirmed on its second report whatever the attack. A newcomer nothing backs shares the
// pool with the forged addresses and is not taken while the flood lasts: the honest limit.
// REQ: OA-TRK-450
#[test]
fn a_flood_of_lone_forged_addresses_fills_the_pool_and_refuses_no_backed_newcomer() {
    let o = run(
        4096,
        300,
        Attack {
            lone_per_s: 1000,
            pairs_per_s: 0,
        },
        40,
    );
    assert_eq!(o.backed.never, 0, "{}", fmt_q(&o.backed));
    assert!(o.backed.confirmed_s.iter().all(|&v| (v - 0.5).abs() < 1e-9));
    assert_eq!(o.capacity_refused, 0);
    assert!(o.pool_refused > 30_000, "{}", o.pool_refused);
    assert!(o.pool_max <= 1024, "{}", o.pool_max);
    assert!(
        o.unbacked.never > 0,
        "an unbacked newcomer was refused for as long as the flood lasted: {}",
        fmt_q(&o.unbacked)
    );
}

// Derivation: a source confirms at most 128 + 32 a second, and a track left alone is dropped 60 s
// after its last report, so over any 60.5 s at most 128 + 32 x 60.5 = 2,064 forged tracks are live,
// 2,080 with the 61 s of the window. 40 forged addresses a second with two reports each ask for 40
// tokens a second and are given 32: the live forged tracks reach 128 + 32 x 60 = 2,048 less what
// ended meanwhile, so between 1,900 and 2,080. The tentative ones that were not given a token wait
// out their window in the pool (8 a second for 60 s is 480, under its 3,072).
// REQ: OA-TRK-450
#[test]
fn confirmed_forged_tracks_are_held_to_the_bucket_times_the_drop_age() {
    let o = run(
        12_288,
        300,
        Attack {
            lone_per_s: 0,
            pairs_per_s: 40,
        },
        150,
    );
    assert!(
        (1_900..=2_080).contains(&o.forged_confirmed_max),
        "{}",
        o.forged_confirmed_max
    );
    assert_eq!((o.capacity_refused, o.pool_refused), (0, 0));
    assert!(o.pool_max <= 600, "{}", o.pool_max);
    assert_eq!(o.backed.never, 0, "{}", fmt_q(&o.backed));
}

// Derivation: 400 forged addresses a second with two reports each fill the pool of 3,072 in about
// 8 s (the pool is a quarter of 12,288). Every address after that is refused and counted until the
// held tentative ones expire 60 s after their last report; only those begun in the first seconds had
// a token (128 saved and 32 a second), so the live forged tracks never pass 128 + 32 x 8 = 384 and a
// few more (measured 388), well under the bound of the bucket. The table is never full and a
// backed newcomer is confirmed on its second report.
// REQ: OA-TRK-450
#[test]
fn a_fast_flood_of_pairs_is_stopped_by_the_pool_before_the_bucket() {
    let o = run(
        12_288,
        300,
        Attack {
            lone_per_s: 0,
            pairs_per_s: 400,
        },
        150,
    );
    assert!(
        o.forged_confirmed_max <= 2_080,
        "{}",
        o.forged_confirmed_max
    );
    assert!(o.forged_confirmed_max >= 300, "{}", o.forged_confirmed_max);
    assert_eq!(o.pool_max, 3_072);
    assert_eq!(o.capacity_refused, 0);
    assert!(o.pool_refused > 100_000, "{}", o.pool_refused);
    assert_eq!(o.backed.never, 0, "{}", fmt_q(&o.backed));
}

// Derivation: the same flood as above begins with the tracker, inside the 120 s in which the
// buckets are not asked, on the 4,096 table with 3,000 real aircraft backed: free places 1,096. The
// forged tracks may confirm without tokens but only while more than the reserve of 512 places are
// free, so they never take the places of the 3,000 real aircraft (fewer than 1,096 forged live), the
// table is never full, and every backed newcomer is confirmed on its second report (0.5 s).
// REQ: OA-TRK-450
#[test]
fn a_flood_that_begins_with_the_tracker_cannot_pass_the_reserve() {
    for pairs in [100, 1_000] {
        let o = run_from(
            4096,
            3_000,
            Attack {
                lone_per_s: 0,
                pairs_per_s: pairs,
            },
            100,
            0,
        );
        assert_eq!(o.backed.never, 0, "{}", fmt_q(&o.backed));
        assert!(o.backed.confirmed_s.iter().all(|&v| v <= 0.5 + 1e-9));
        assert_eq!(o.capacity_refused, 0);
        assert!(o.forged_confirmed_max < 1_096, "{}", o.forged_confirmed_max);
        assert!(o.pool_refused > 0);
    }
}

// Derivation: on both tables, whatever the attack (lone or pairs, 100, 1,000 and 10,000 a second),
// a backed newcomer is never refused and is confirmed on its second report, 0.5 s after the first:
// the reserve of 512 places is never touched by an unbacked address, and one backed newcomer a second
// uses one place.
// REQ: OA-TRK-450
#[test]
fn backed_newcomers_are_never_refused_by_any_flood_on_either_table() {
    for (table, background) in [(4096usize, 3_000u32), (12_288, 7_300)] {
        for (lone, pairs) in [(100, 0), (10_000, 0), (0, 1_000), (1_000, 1_000)] {
            let o = run(
                table,
                background,
                Attack {
                    lone_per_s: lone,
                    pairs_per_s: pairs,
                },
                60,
            );
            assert_eq!(
                o.backed.never,
                0,
                "{table} {lone} {pairs}: {}",
                fmt_q(&o.backed)
            );
            assert!(
                o.backed.confirmed_s.iter().all(|&v| v <= 2.0),
                "{table} {lone} {pairs}: {}",
                fmt_q(&o.backed)
            );
            assert_eq!(o.capacity_refused, 0, "{table} {lone} {pairs}");
        }
    }
}

/// A tracker that starts, or has its feed back after a gap, with `aircraft` real aircraft each
/// reporting once a second from the first second, none backed (or all backed): the seconds from an
/// aircraft's first report to its track being confirmed.
fn cold_start(table: usize, aircraft: u32, backed: bool, seconds: i64, interval_s: u32) -> Delays {
    let cfg = TrackerConfig {
        max_tracks: table,
        out_capacity: 1 << 17,
        log_capacity: 1 << 12,
        init_m: 2,
        init_n: 3,
        // The live ADS-B window of the session profile (readsb's coverage gap).
        init_confirm_window_ns: oa_track_core::params::ADSB_CONFIRM_WINDOW_NS,
        ..DEFAULT_CONFIG
    };
    let mut t: Tracker = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let base = 1_000 * S;
    let mut first: Vec<Option<i64>> = vec![None; aircraft as usize];
    let mut confirmed: Vec<Option<i64>> = vec![None; aircraft as usize];
    let per_second = aircraft.div_ceil(interval_s).max(1);
    for sec in 0..seconds {
        // Aircraft k reports every `interval_s` seconds, in second `k % interval_s` of each interval.
        for k in (0..aircraft).filter(|k| i64::from(k % interval_s) == sec % i64::from(interval_s))
        {
            let when = base + sec * S + i64::from(k / interval_s) * S / i64::from(per_second);
            tracker_update(&mut t, &report(0x400000 + k, when, backed), &mut out);
            let i = k as usize;
            if first[i].is_none() {
                first[i] = Some(when);
            }
            if confirmed[i].is_none() && tracker_is_confirmed(&t, 0x400000 + k) {
                confirmed[i] = Some(when);
            }
        }
        output_clear(&mut out);
    }
    let mut d = Delays::default();
    for i in 0..aircraft as usize {
        match (first[i], confirmed[i]) {
            (Some(f), Some(c)) => d.confirmed_s.push((c - f) as f64 / S as f64),
            _ => d.never += 1,
        }
    }
    d
}

// Derivation: a tracker that starts mid-traffic, 7,300 aircraft that nothing backs on the 12,288 table,
// each reporting every 1, 5 or 12 s from the first second. The pool limit and the bucket are off for
// 120 s, so every aircraft is admitted on its first report, confirmed on its second, one interval
// later: the delay is the interval, and no aircraft is untracked. The bar is every aircraft tracked
// within 3 of its own intervals.
// REQ: OA-TRK-450
#[test]
fn a_restart_tracks_every_unbacked_aircraft_within_three_of_its_report_intervals() {
    for interval in [1u32, 5, 12] {
        let d = cold_start(12_288, 7_300, false, 60, interval);
        assert_eq!(d.never, 0, "{interval} s: {}", fmt_q(&d));
        let max = d.quantile(1.0).unwrap();
        assert!(
            max <= f64::from(3 * interval),
            "{interval} s: {}",
            fmt_q(&d)
        );
    }
}

fn print_cold_starts() {
    for (table, aircraft) in [(4096usize, 3_000u32), (12_288, 7_300)] {
        for interval in [1u32, 5, 12] {
            for backed in [false, true] {
                eprintln!(
                    "cold start, table {table}, {aircraft} aircraft every {interval} s from second 0, backed {backed}, 300 s: {}",
                    fmt_q(&cold_start(table, aircraft, backed, 300, interval))
                );
            }
        }
    }
}

// The cold-start figures alone (to compare two builds).
#[test]
#[ignore = "measurement, run by the flood-measure workflow"]
fn measure_cold_start() {
    print_cold_starts();
}

// The measured report: figures printed for the requirement. Run with `-- --ignored --nocapture`.
#[test]
#[ignore = "measurement, run by the flood-measure workflow"]
fn measure() {
    print_cold_starts();
    for (table, background) in [(4096usize, 3000u32), (12_288, 7_300)] {
        for (label, a) in [
            (
                "start lone 1000/s",
                Attack {
                    lone_per_s: 1_000,
                    pairs_per_s: 0,
                },
            ),
            (
                "start pairs 100/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 100,
                },
            ),
            (
                "start pairs 1000/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 1_000,
                },
            ),
        ] {
            let o = run_from(table, background, a, 300, 0);
            eprintln!(
                "table {table} {label} from second 0: backed [{}] unbacked [{}] forged confirmed max {} pool max {} capacity_refused {} pool_refused {} flood_held {}",
                fmt_q(&o.backed),
                fmt_q(&o.unbacked),
                o.forged_confirmed_max,
                o.pool_max,
                o.capacity_refused,
                o.pool_refused,
                o.flood_held
            );
        }
        eprintln!("== table {table}, {background} real aircraft");
        for (label, a) in [
            (
                "none",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 0,
                },
            ),
            (
                "lone 100/s",
                Attack {
                    lone_per_s: 100,
                    pairs_per_s: 0,
                },
            ),
            (
                "lone 1000/s",
                Attack {
                    lone_per_s: 1_000,
                    pairs_per_s: 0,
                },
            ),
            (
                "lone 10000/s",
                Attack {
                    lone_per_s: 10_000,
                    pairs_per_s: 0,
                },
            ),
            (
                "pairs 100/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 100,
                },
            ),
            (
                "pairs 1000/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 1_000,
                },
            ),
            (
                "pairs 10000/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 10_000,
                },
            ),
            (
                "both 1000/s",
                Attack {
                    lone_per_s: 1_000,
                    pairs_per_s: 1_000,
                },
            ),
        ] {
            let o = run(table, background, a, 300);
            eprintln!(
                "{label}: backed [{}] unbacked [{}] forged confirmed max {} pool max {} capacity_refused {} pool_refused {} flood_held {}",
                fmt_q(&o.backed),
                fmt_q(&o.unbacked),
                o.forged_confirmed_max,
                o.pool_max,
                o.capacity_refused,
                o.pool_refused,
                o.flood_held
            );
        }
    }
}

// Derivation: the start-up window ends 120 s after the tracker's first report. An attack that begins
// at the end of it (120 s) and later (150, 200 and 300 s) is held to the pool, the reserve and the
// bucket as one that begins at 130 s is: no backed newcomer is refused or delayed, the table is never
// full, and the forged confirmed tracks stay under the table less its reserve. Pairs at 100 a second
// are the flood that confirms the most.
// REQ: OA-TRK-450
#[test]
fn an_attack_that_begins_after_the_start_up_window_is_held_like_one_at_130_seconds() {
    for from_s in [120, 150, 200, 300] {
        let o = run_from(
            4096,
            3_000,
            Attack {
                lone_per_s: 0,
                pairs_per_s: 100,
            },
            60,
            from_s,
        );
        assert_eq!(o.backed.never, 0, "from {from_s}: {}", fmt_q(&o.backed));
        assert!(
            o.backed.confirmed_s.iter().all(|&v| v <= 0.5 + 1e-9),
            "from {from_s}: {}",
            fmt_q(&o.backed)
        );
        assert_eq!(o.capacity_refused, 0, "from {from_s}");
        assert!(
            o.forged_confirmed_max < 1_096,
            "from {from_s}: {}",
            o.forged_confirmed_max
        );
    }
}

// The figures of the start-up window's end: an attack beginning at 0, 60, 119, 120, 121, 150, 200 and
// 300 s after the tracker's first report, on both tables.
#[test]
#[ignore = "measurement, run by the flood-measure workflow"]
fn measure_start_sweep() {
    for (table, background) in [(4096usize, 3000u32), (12_288, 7_300)] {
        for (label, a) in [
            (
                "pairs 100/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 100,
                },
            ),
            (
                "pairs 1000/s",
                Attack {
                    lone_per_s: 0,
                    pairs_per_s: 1_000,
                },
            ),
        ] {
            for from_s in [0, 60, 119, 120, 121, 150, 200, 300] {
                let o = run_from(table, background, a, 120, from_s);
                eprintln!(
                    "table {table} {label} from {from_s} s: backed [{}] unbacked [{}] forged confirmed max {} pool max {} capacity_refused {} pool_refused {} flood_held {}",
                    fmt_q(&o.backed),
                    fmt_q(&o.unbacked),
                    o.forged_confirmed_max,
                    o.pool_max,
                    o.capacity_refused,
                    o.pool_refused,
                    o.flood_held
                );
            }
        }
    }
}
