//! Real-data validation against the FAA MVA and MIA charts (AIXM 5.1). Reads
//! `OPENATCA_DATA` (the openatca-data directory) and fails when it is unset or the files are absent (the tests are `#[ignore]`d; run them with `--ignored`). Run with `--nocapture` for the reports.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_mva::check::rings;
use oa_mva::*;
use std::path::PathBuf;

fn mva_dir() -> PathBuf {
    let Some(d) = std::env::var_os("OPENATCA_DATA").filter(|d| !d.is_empty()) else {
        panic!("OPENATCA_DATA is not set; this test needs the real MVA charts");
    };
    let p = PathBuf::from(d).join("raw/mva");
    assert!(p.join("ZAU_TAV.xml").is_file(), "{} is absent", p.display());
    p
}

fn loaded() -> DirLoad {
    load_directory(&mva_dir()).unwrap()
}

// REQ: OA-MVA-015
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn real_charts_all_load_with_no_refusal() {
    let l = loaded();
    for (name, r) in &l.files {
        assert!(r.is_ok(), "{name}: {r:?}");
    }
    let m = &l.model;
    eprintln!(
        "{} files, {} charts, {} sectors, {} rings, {} vertices",
        l.files.len(),
        chart_count(m),
        sector_count(m),
        m.ring_vert_count.len(),
        m.vert_lat_e7.len()
    );
    assert_eq!(l.files.len(), 35);
    assert_eq!(chart_count(m), 35);
    assert_eq!(sector_count(m), 423);
    assert_eq!(m.ring_vert_count.len(), 604);
    for set in [SetKind::Fus3, SetKind::Fus5, SetKind::Tav] {
        let alts: Vec<i32> = (0..sector_count(m))
            .filter(|&i| m.set[i] == set)
            .map(|i| m.min_alt_ft[i])
            .collect();
        eprintln!(
            "{}: {} sectors, {} to {} ft",
            set.name(),
            alts.len(),
            alts.iter().min().unwrap(),
            alts.iter().max().unwrap()
        );
        assert!(alts.iter().all(|a| (2000..=4300).contains(a)));
    }
    // Queries on known places. O'Hare (41.9786 N, 87.9048 W) is inside Chicago TRACON's charts and
    // the Chicago center chart; Rockford's field (42.1954, -89.0972) inside the RFD chart.
    for (lat, lon, set) in [
        (41.9786, -87.9048, SetKind::Fus3),
        (41.9786, -87.9048, SetKind::Fus5),
        (41.9786, -87.9048, SetKind::Tav),
        (42.1954, -89.0972, SetKind::Fus3),
    ] {
        let a = min_altitude_at(m, lat, lon, set)
            .unwrap()
            .expect("inside a chart");
        eprintln!("{lat},{lon} {}: {a:?}", set.name());
        assert!((2000..=4300).contains(&a.min_alt_ft));
    }
    // The middle of Lake Superior is in no chart.
    assert_eq!(
        min_altitude_at(m, 47.5, -88.0, SetKind::Fus3).unwrap(),
        None
    );
    // Radius lookahead from O'Hare finds the Chicago sectors and is a superset of containment.
    let near = sectors_within_radius(m, 41.9786, -87.9048, 20.0, SetKind::Fus3).unwrap();
    let mut inside = Vec::new();
    sectors_containing(m, 41.9786, -87.9048, SetKind::Fus3, &mut inside).unwrap();
    assert!(!inside.is_empty() && inside.iter().all(|s| near.contains(s)));
    eprintln!("sectors within 20 nm of O'Hare (FUS3): {}", near.len());
}

// REQ: OA-MVA-016
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn real_rings_close_and_do_not_cross() {
    let l = loaded();
    let m = &l.model;
    let (mut most, mut total) = (0u64, 0u64);
    for i in 0..sector_count(m) {
        let p = rings::sector_edge_pairs(m, SectorIx(i as u32));
        most = most.max(p);
        total += p;
    }
    eprintln!("edge pairs: largest sector {most}, whole model {total}");
    assert!(most.saturating_mul(4) < rings::MAX_SECTOR_EDGE_PAIRS);
    assert!(total.saturating_mul(4) < rings::MAX_MODEL_EDGE_PAIRS);
    let r = rings::model_rings(m).unwrap();
    eprintln!("{r:?}");
    assert_eq!(r.not_closed, 0);
    assert_eq!(r.proper_crossings, 0, "a polygon crosses itself");
    assert_eq!(r.spikes, 0);
    assert_eq!(r.holes_outside, 0);
    assert_eq!(r.zero_area, 0);
}

// REQ: OA-MVA-024
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn real_zjx_charts_all_load_including_the_sub_area_chart() {
    let Some(d) = std::env::var_os("OPENATCA_DATA").filter(|d| !d.is_empty()) else {
        panic!("OPENATCA_DATA is not set; this test needs the real ZJX charts");
    };
    let dir = PathBuf::from(d).join("raw/mva-zjx");
    assert!(
        dir.join("SAV_LHW_MVA.xml").is_file(),
        "{} is absent",
        dir.display()
    );
    let l = load_directory(&dir).unwrap();
    for (name, r) in &l.files {
        assert!(r.is_ok(), "{name}: {r:?}");
    }
    let m = &l.model;
    eprintln!(
        "{} files, {} charts, {} sectors",
        l.files.len(),
        chart_count(m),
        sector_count(m)
    );
    assert_eq!(l.files.len(), 20);
    assert_eq!(chart_count(m), 20);
    let c = (0..chart_count(m))
        .find(|&c| m.chart_set[c] == SetKind::Sub)
        .unwrap();
    assert_eq!(chart_set_text(m, c), "SUB LHW");
    assert_eq!(
        sector_count(m) - m.set.iter().filter(|s| **s != SetKind::Sub).count(),
        17
    );
}
