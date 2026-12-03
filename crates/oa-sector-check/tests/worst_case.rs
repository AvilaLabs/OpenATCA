//! The most work the limits allow: 128 sectors, 512 volumes, 8192 vertices and 31 layers, every
//! ring valid and the tiling exact; then the same with one vertex moved a unit. The times and the
//! process's peak resident memory are written straight to stderr, which the test harness does
//! not capture, so a passing run shows them in the log.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::io::Write;
use std::time::Instant;

use common::*;
use oa_sector_check::{Verdict, MAX_ALTITUDES, MAX_SECTORS, MAX_VERTICES, MAX_VOLUMES};

/// Peak resident memory of this process so far, kilobytes (`VmHWM`), 0 where unreadable.
fn peak_rss_kb() -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap_or(0)
}

/// A strip `20 x 100` at `x0` with `n` vertices: the extra ones lie on its bottom edge.
fn strip(x0: i32, n: usize) -> Vec<oa_sector_check::Point> {
    let mut ring = vec![pt(x0, 0)];
    for i in 1..=(n - 4) {
        ring.push(pt(x0 + i32::try_from(i).unwrap(), 0));
    }
    ring.push(pt(x0 + 20, 0));
    ring.push(pt(x0 + 20, 100));
    ring.push(pt(x0, 100));
    ring
}

/// 481 strips through every altitude and a column of 31 cells one layer thick: 512 volumes in
/// 128 sectors, 32 altitudes, 8192 vertices with the boundary's.
fn worst() -> Case {
    let mut sectors: Vec<Sec> = (0..97).map(|k| (1 + k, Vec::new())).collect();
    for i in 0..481usize {
        let n = if i < 368 { 17 } else { 16 };
        let x0 = i32::try_from(20 * i).unwrap();
        sectors[i % 97].1.push((strip(x0, n), 0, 3100));
    }
    let col = 20 * 481;
    for k in 0..31i32 {
        sectors.push((
            98 + u32::try_from(k).unwrap(),
            vec![(rect(col, 0, col + 20, 100), 100 * k, 100 * (k + 1))],
        ));
    }
    Case {
        boundary: (rect(0, 0, col + 20, 100), 0, 3100),
        sectors,
    }
}

#[test]
fn worst_case_time_and_memory() {
    let c = worst();
    let volumes: usize = c.sectors.iter().map(|(_, v)| v.len()).sum();
    let vertices: usize = c.boundary.0.len()
        + c.sectors
            .iter()
            .flat_map(|(_, v)| v.iter().map(|x| x.0.len()))
            .sum::<usize>();
    assert_eq!(
        (c.sectors.len(), volumes, vertices),
        (MAX_SECTORS, MAX_VOLUMES, MAX_VERTICES)
    );
    let mut alts: Vec<i32> = vec![0, 3100];
    for (_, v) in &c.sectors {
        alts.extend(v.iter().flat_map(|x| [x.1, x.2]));
    }
    alts.sort_unstable();
    alts.dedup();
    assert_eq!(alts.len(), MAX_ALTITUDES);

    let mut err = std::io::stderr();
    let base = peak_rss_kb();
    let t = Instant::now();
    let (r, f) = c.run(0, 64);
    let good = t.elapsed();
    let after_good = peak_rss_kb();
    assert_eq!(f, vec![]);
    assert_eq!(r.verdict, Verdict::Pass);
    assert!(r.tiling_checked);

    // one vertex moved a unit: the top right corner of the first strip
    let mut bad = worst();
    let ring = &mut bad.sectors[0].1[0].0;
    let last = ring.len() - 2;
    ring[last].lat += 1;
    let t = Instant::now();
    let (r, f) = bad.run(0, 64);
    let wrong = t.elapsed();
    let after_bad = peak_rss_kb();
    assert_eq!(r.verdict, Verdict::Fail);
    assert!(r.blocking > 0 && !f.is_empty());
    let _ = writeln!(
        err,
        "WORST-CASE tiling good: {:.3} s; one wrong vertex: {:.3} s ({} findings); peak RSS before {} kB, after good {} kB, after wrong {} kB",
        good.as_secs_f64(),
        wrong.as_secs_f64(),
        r.blocking,
        base,
        after_good,
        after_bad
    );
}
