//! Measures the demo's conflict alert at other look-aheads (row w6-11). The alert volume stays at
//! 5 NM and 1,000 ft; only `DemoEngineConfig::ca_look_ahead_ns` is varied, on the committed cut of
//! the pinned hour, free play for the whole hour and the three scenarios with the reference
//! controller's entries. The traffic is recorded and the engine draws nothing at random, so the
//! table is the same every run. The truth a real conflict is judged against is the cut's own
//! reports, interpolated to each second.
//!
//! To print the table: `cargo test -p oa-demo-engine --release --test look_ahead -- --ignored --nocapture`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]

use oa_demo_engine::*;
use std::collections::{BTreeMap, BTreeSet};

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
/// Unix nanoseconds of 21:00:00Z on 17 November 2026, the start of the hour.
const EPOCH_NS: i64 = 1_794_949_200_000_000_000;
const HOUR_S: usize = 3_600;
/// The separation minima the demo keeps, nautical miles and feet.
const H_NM: f64 = 5.0;
const V_FT: f64 = 1_000.0;
const M_PER_NM: f64 = 1_852.0;
/// The longest gap between two reports of an aircraft over which its position is interpolated, seconds.
const MAX_GAP_S: i64 = 20;
/// Two spells of lost separation of a pair less than this far apart are one real conflict, seconds.
const MERGE_S: i64 = 10;
/// An alert that ends this soon after it opens is a flicker, seconds.
const SHORT_S: i64 = 10;
/// The hysteresis of the demo's alert, seconds (`demo_ca_config`).
const HYSTERESIS_S: i64 = 5;
/// An alert this soon after the loss began is a late alert on the same conflict, not a missed one, seconds.
const LATE_S: i64 = 60;

type Pair = (u32, u32);

fn sha() -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&CUT_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

fn sector_sha() -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&SECTOR_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

fn sector_bytes() -> Vec<u8> {
    std::fs::read(SECTOR_PATH).unwrap()
}

fn cut_bytes() -> Vec<u8> {
    std::fs::read(CUT_PATH).unwrap()
}

fn pair_of(a: u32, b: u32) -> Pair {
    (a.min(b), a.max(b))
}

/// The recorded truth: for each second of the hour, where each aircraft was, as (north m, east m, ft).
struct Truth {
    /// Real addresses of the slots, by slot and time: (from_ms, address), ascending.
    slots: BTreeMap<u16, Vec<(i64, u32)>>,
    /// Per pair, the seconds it was inside 5 NM and 1,000 ft.
    loss: BTreeMap<Pair, Vec<i64>>,
}

impl Truth {
    fn address(&self, slot: u16, at_ms: i64) -> u32 {
        let list = &self.slots[&slot];
        list.iter()
            .rev()
            .find(|(from, _)| *from <= at_ms)
            .unwrap()
            .1
    }

    fn address_of_alert(&self, synthetic: u32, at_ms: i64) -> u32 {
        let slot = u16::try_from(synthetic - SYNTHETIC_ADDRESS_BASE).unwrap();
        self.address(slot, at_ms)
    }

    /// Start seconds of each real conflict of every pair, spells less than [`MERGE_S`] apart merged.
    fn conflicts(&self) -> Vec<(Pair, i64)> {
        let mut out = Vec::new();
        for (pair, secs) in &self.loss {
            let mut last = i64::MIN;
            for &s in secs {
                if last == i64::MIN || s - last > MERGE_S {
                    out.push((*pair, s));
                }
                last = s;
            }
        }
        out.sort_by_key(|(p, s)| (*s, *p));
        out
    }
}

fn truth() -> Truth {
    let (reports, identities) = demo_cut_traffic(&cut_bytes(), sha()).unwrap();
    let mut slots: BTreeMap<u16, Vec<(i64, u32)>> = BTreeMap::new();
    let mut ids = identities;
    ids.sort_by_key(|i| (i.index, i.from_ms));
    for i in &ids {
        slots
            .entry(i.index)
            .or_default()
            .push((i.from_ms, i.address));
    }
    let mut truth = Truth {
        slots,
        loss: BTreeMap::new(),
    };
    // Each aircraft's reports, in time order.
    let mut by_addr: BTreeMap<u32, Vec<(i64, f64, f64, f64)>> = BTreeMap::new();
    for r in &reports {
        let addr = truth.address(r.aircraft_index, r.virtual_time_ms);
        by_addr.entry(addr).or_default().push((
            r.virtual_time_ms,
            f64::from(r.lat_e7) * 1e-7,
            f64::from(r.lon_e7) * 1e-7,
            f64::from(r.altitude_ft),
        ));
    }
    // Position of each aircraft at each whole second between its reports.
    let mut at: Vec<Vec<(u32, f64, f64, f64)>> = vec![Vec::new(); HOUR_S + 1];
    for (addr, rows) in &by_addr {
        for w in rows.windows(2) {
            let (t0, t1) = (w[0].0, w[1].0);
            if t1 - t0 > MAX_GAP_S * 1_000 {
                continue;
            }
            let first = (t0 + 999) / 1_000;
            let last = t1 / 1_000;
            for s in first..=last {
                if !(0..=HOUR_S as i64).contains(&s) {
                    continue;
                }
                let f = if t1 == t0 {
                    0.0
                } else {
                    (s * 1_000 - t0) as f64 / (t1 - t0) as f64
                };
                let lerp = |a: f64, b: f64| a + (b - a) * f;
                at[s as usize].push((
                    *addr,
                    lerp(w[0].1, w[1].1),
                    lerp(w[0].2, w[1].2),
                    lerp(w[0].3, w[1].3),
                ));
            }
        }
    }
    for (s, here) in at.iter().enumerate() {
        for (i, a) in here.iter().enumerate() {
            for b in &here[i + 1..] {
                if a.0 == b.0 || (a.3 - b.3).abs() >= V_FT {
                    continue;
                }
                let mean_lat = ((a.1 + b.1) / 2.0).to_radians();
                let dn = (a.1 - b.1).to_radians() * 6_371_008.8;
                let de = (a.2 - b.2).to_radians() * 6_371_008.8 * mean_lat.cos();
                if dn.hypot(de) < H_NM * M_PER_NM {
                    truth
                        .loss
                        .entry(pair_of(a.0, b.0))
                        .or_default()
                        .push(s as i64);
                }
            }
        }
    }
    truth
}

/// One alert the demo showed: its pair, the second it opened and the second it was no longer shown
/// (none if it was open at the end of the run).
#[derive(Clone, Copy, Debug)]
struct Seen {
    pair: Pair,
    start_s: i64,
    gone_s: Option<i64>,
}

/// Steps a session one second at a time over `from_ms..to_ms`, applying the reference entries, and
/// returns every alert shown. Alerts open at `from_ms` are those the session started with.
fn watch(truth: &Truth, mut session: Session, inputs: &[Input], to_ms: u64) -> Vec<Seen> {
    let mut open: BTreeMap<(u32, u32, i64), usize> = BTreeMap::new();
    let mut seen: Vec<Seen> = Vec::new();
    let mut next = 0;
    while session.now_ms() < to_ms {
        let t = session.now_ms() + 1_000;
        session.run_to(t).unwrap();
        while let Some(input) = inputs.get(next).filter(|i| i.at_ms <= t) {
            session.enter(input.line).unwrap();
            next += 1;
        }
        let now_s = (t / 1_000) as i64;
        let mut here = BTreeSet::new();
        for a in session.engine().active_ca_alerts() {
            let key = (a.addr_a, a.addr_b, a.start_ns);
            here.insert(key);
            if let std::collections::btree_map::Entry::Vacant(slot) = open.entry(key) {
                let start_ms = (a.start_ns - EPOCH_NS) / 1_000_000;
                let pair = pair_of(
                    truth.address_of_alert(a.addr_a, start_ms),
                    truth.address_of_alert(a.addr_b, start_ms),
                );
                seen.push(Seen {
                    pair,
                    start_s: start_ms / 1_000,
                    gone_s: None,
                });
                slot.insert(seen.len() - 1);
            }
        }
        let gone: Vec<_> = open
            .iter()
            .filter(|(k, _)| !here.contains(k))
            .map(|(k, i)| (*k, *i))
            .collect();
        for (k, i) in gone {
            seen[i].gone_s = Some(now_s);
            open.remove(&k);
        }
    }
    seen
}

fn free_play(truth: &Truth, look_ahead_ns: Option<i64>) -> Vec<Seen> {
    let (engine, _) = from_demo_assets_with_look_ahead(
        &cut_bytes(),
        sha(),
        &sector_bytes(),
        sector_sha(),
        look_ahead_ns,
    )
    .unwrap();
    let session = Session::new(engine, None).unwrap();
    watch(truth, session, &[], 3_600_000)
}

#[derive(Debug, PartialEq)]
struct Row {
    look_ahead_s: i64,
    opened: usize,
    nuisance: usize,
    /// Alerts whose pair did not lose separation in the look-ahead after the alert opened.
    unconfirmed: usize,
    conflicts: usize,
    warn_median_s: Option<f64>,
    warn_min_s: Option<i64>,
    missed: usize,
    /// Of the missed, those whose pair had an alert open within [`LATE_S`] after the loss began.
    late: usize,
    short: usize,
}

fn row(truth: &Truth, look_ahead_s: i64, seen: &[Seen]) -> Row {
    let nuisance = seen
        .iter()
        .filter(|a| !truth.loss.contains_key(&a.pair))
        .count();
    let unconfirmed = seen
        .iter()
        .filter(|a| {
            !truth.loss.get(&a.pair).is_some_and(|secs| {
                secs.iter()
                    .any(|&s| s >= a.start_s && s <= a.start_s + look_ahead_s)
            })
        })
        .count();
    let short = seen
        .iter()
        .filter(|a| a.gone_s.is_some_and(|g| g - a.start_s <= SHORT_S))
        .count();
    let mut warns = Vec::new();
    let mut missed = 0;
    let mut late = 0;
    let conflicts = truth.conflicts();
    for (pair, loss_s) in &conflicts {
        // The alert shown at the loss, or within the hysteresis before it, that opened last.
        let alert = seen
            .iter()
            .filter(|a| {
                a.pair == *pair
                    && a.start_s <= *loss_s
                    && a.gone_s.is_none_or(|g| g + HYSTERESIS_S > *loss_s)
            })
            .max_by_key(|a| a.start_s);
        match alert {
            Some(a) => warns.push(loss_s - a.start_s),
            None => {
                missed += 1;
                if seen
                    .iter()
                    .any(|a| a.pair == *pair && a.start_s > *loss_s && a.start_s <= loss_s + LATE_S)
                {
                    late += 1;
                }
            }
        }
    }
    warns.sort_unstable();
    let warn_median_s = (!warns.is_empty()).then(|| {
        let n = warns.len();
        if n % 2 == 1 {
            warns[n / 2] as f64
        } else {
            (warns[n / 2 - 1] + warns[n / 2]) as f64 / 2.0
        }
    });
    Row {
        look_ahead_s,
        opened: seen.len(),
        nuisance,
        unconfirmed,
        conflicts: conflicts.len(),
        warn_median_s,
        warn_min_s: warns.first().copied(),
        missed,
        late,
        short,
    }
}

/// The look-aheads measured, seconds: 30 to 180 in steps of 15, and the demo's own if it is not
/// among them.
fn values() -> Vec<i64> {
    let mut v: Vec<i64> = (30..=180).step_by(15).collect();
    let own = DemoEngineConfig::recorded(0, 1_000, 0, 0, 0).ca_look_ahead_ns / 1_000_000_000;
    if !v.contains(&own) {
        v.push(own);
        v.sort_unstable();
    }
    v
}

fn fmt_opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".to_string(), |x| x.to_string())
}

#[test]
#[ignore = "prints the table; about a minute"]
fn print_the_table() {
    let truth = truth();
    let own = DemoEngineConfig::recorded(0, 1_000, 0, 0, 0).ca_look_ahead_ns / 1_000_000_000;
    println!(
        "free play: the recorded hour, {} s; real conflicts (pairs inside 5 NM and 1,000 ft, spells within {} s merged): {}; pairs that ever lost separation: {}",
        HOUR_S,
        MERGE_S,
        truth.conflicts().len(),
        truth.loss.len()
    );
    println!("| look-ahead s | alerts/hour | nuisance | no loss within look-ahead | real conflicts | warning median s | warning min s | missed | of them alerted later within 60 s | open and close within 10 s |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for la in values() {
        let r = row(&truth, la, &free_play(&truth, Some(la * 1_000_000_000)));
        println!(
            "| {}{} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            r.look_ahead_s,
            if la == own { " (demo)" } else { "" },
            r.opened,
            r.nuisance,
            r.unconfirmed,
            r.conflicts,
            fmt_opt(r.warn_median_s),
            fmt_opt(r.warn_min_s),
            r.missed,
            r.late,
            r.short
        );
    }
    println!();
    println!("scenarios with the reference controller's entries: alerts opened in the window, of them open and close within 10 s, and the scripted pair's first alert in the window");
    println!("| scenario | look-ahead s | alerts | within 10 s | first alert of the scripted pair, s before the recorded first loss | alert before the first entry |");
    println!("|---|---|---|---|---|---|");
    for sc in &SCENARIOS {
        let scripted: Option<Pair> = match sc.id {
            "conflict" => Some(pair_of(0xA4_3B91, 0xA5_DCDE)),
            "level-off" => Some(pair_of(0xA0_B867, 0xAD_22E1)),
            _ => None,
        };
        for la in values() {
            let (engine, _) = from_demo_assets_with_look_ahead(
                &cut_bytes(),
                sha(),
                &sector_bytes(),
                sector_sha(),
                Some(la * 1_000_000_000),
            )
            .unwrap();
            let session = Session::new(engine, Some(sc)).unwrap();
            let seen = watch(&truth, session, sc.solution, sc.end_ms());
            let short = seen
                .iter()
                .filter(|a| a.gone_s.is_some_and(|g| g - a.start_s <= SHORT_S))
                .count();
            let first_entry_s = sc.solution.first().map(|i| (i.at_ms / 1_000) as i64);
            let (lead, before) = match scripted {
                Some(pair) => {
                    let loss = truth
                        .conflicts()
                        .into_iter()
                        .find(|(p, s)| *p == pair && *s * 1_000 >= sc.start_ms() as i64)
                        .map(|(_, s)| s);
                    let alert = seen.iter().find(|a| a.pair == pair).map(|a| a.start_s);
                    (
                        match (loss, alert) {
                            (Some(l), Some(a)) => (l - a).to_string(),
                            _ => "-".to_string(),
                        },
                        match (alert, first_entry_s) {
                            (Some(a), Some(e)) => (a < e).to_string(),
                            _ => "-".to_string(),
                        },
                    )
                }
                None => ("-".to_string(), "-".to_string()),
            };
            println!(
                "| {} | {} | {} | {} | {} | {} |",
                sc.id,
                la,
                seen.len(),
                short,
                lead,
                before
            );
        }
    }
}

// The measurement is the same on every run, and the demo's own value is what an untouched engine does.
// REQ: OA-DEMO-006
#[test]
fn the_measurement_is_deterministic_and_the_demos_own_value_is_the_default() {
    let truth = truth();
    let own = DemoEngineConfig::recorded(0, 1_000, 0, 0, 0).ca_look_ahead_ns;
    let a = row(&truth, own / 1_000_000_000, &free_play(&truth, Some(own)));
    let b = row(&truth, own / 1_000_000_000, &free_play(&truth, Some(own)));
    let c = row(&truth, own / 1_000_000_000, &free_play(&truth, None));
    assert_eq!(a, b);
    assert_eq!(a, c);
    // The recorded hour holds real conflicts and the demo's alert shows alerts on them.
    assert!(a.conflicts > 0 && a.opened > 0);
}
