//! Timings and sizes of a full 12 288-aircraft table. Run in release through the lane workflow
//! (filter `measure_show`): it then fails on purpose so that the numbers appear in the log.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_adsb_check::*;
use std::hint::black_box;
use std::time::Instant;

const N: usize = 12_288;

struct Rng(u64);

impl Rng {
    fn step(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// Median, 99th percentile and mean of `ns`, nanoseconds.
fn summary(label: &str, mut ns: Vec<u64>) -> String {
    ns.sort_unstable();
    let at = |p: f64| {
        ns.get(((ns.len() - 1) as f64 * p) as usize)
            .copied()
            .unwrap_or(0)
    };
    let mean = ns.iter().sum::<u64>() as f64 / ns.len() as f64;
    format!(
        "{label}: n={} p50={} ns p99={} ns mean={mean:.0} ns\n",
        ns.len(),
        at(0.50),
        at(0.99)
    )
}

fn plot_at(time: u64) -> Plot {
    Plot {
        time_ns: time,
        ..plot_north()
    }
}

fn report_for(address: u32, time: u64) -> Report {
    Report {
        address,
        time_ns: time,
        ..report_north()
    }
}

fn timed<T>(f: impl FnOnce() -> T) -> u64 {
    let start = Instant::now();
    black_box(f());
    start.elapsed().as_nanos() as u64
}

#[test]
fn measure_show_timings_and_sizes() {
    let release = !cfg!(debug_assertions);
    let reps: usize = if release { 200_000 } else { 5_000 };
    let new_reps: usize = if release { 8_000 } else { 1_000 };
    let c = config();
    let mut table = Box::new(CheckTable::<N>::new());
    for i in 0..N {
        let a = 2 * i as u32 + 1;
        table.observe(&report_for(a, T0), &plot_at(T0), &c).unwrap();
    }
    assert_eq!(table.len(), N);
    let mut out = String::new();
    out.push_str(&format!(
        "release={release}\nsize_of CheckTable<{N}> = {} bytes\nsize_of Listing<{N}> = {} bytes\nsize_of Entry = {} bytes\n",
        std::mem::size_of::<CheckTable<N>>(),
        std::mem::size_of::<Listing<N>>(),
        std::mem::size_of::<Entry>()
    ));

    let mut rng = Rng(7);
    let known: Vec<u64> = (0..reps)
        .map(|_| {
            let a = 2 * (rng.step() % N as u64) as u32 + 1;
            let (r, p) = (report_for(a, T0), plot_at(T0));
            timed(|| table.observe(&r, &p, &c).unwrap())
        })
        .collect();
    out.push_str(&summary("observe, known address, full table", known));

    // Every entry is stale at T0 + 61 s; each new address replaces the oldest stale one.
    let later = T0 + 61 * SEC;
    let new: Vec<u64> = (0..new_reps)
        .map(|i| {
            let a = (((i as u64 + 1) * 2_654_435_761) % 0x7F_FFFF) as u32 * 2;
            let (r, p) = (report_for(a, later), plot_at(later));
            timed(|| table.observe(&r, &p, &c).unwrap())
        })
        .collect();
    out.push_str(&summary(
        "observe, new address with replacement, full table",
        new,
    ));

    let (r, p) = (report_north(), plot_north());
    let res: Vec<u64> = (0..reps)
        .map(|_| timed(|| residual(black_box(&r), black_box(&p), &c).unwrap()))
        .collect();
    out.push_str(&summary("residual", res));
    let ell: Vec<u64> = (0..reps).map(|_| timed(oa_geo::wgs84)).collect();
    out.push_str(&summary("oa_geo::wgs84() alone", ell));

    let lists: Vec<u64> = (0..20)
        .map(|_| timed(|| table.list(later, &c).entries().len()))
        .collect();
    out.push_str(&summary("list by value", lists));
    let mut buf = vec![EMPTY_ENTRY; N];
    let into: Vec<u64> = (0..20)
        .map(|_| timed(|| table.list_into(later, &c, &mut buf)))
        .collect();
    out.push_str(&summary("list_into a caller's slice", into));

    println!("{out}");
    if let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path) {
            let _ = writeln!(f, "```\n{out}```");
        }
    }
    assert!(
        !std::env::args().any(|a| a.contains("measure_show")),
        "{out}"
    );
}
