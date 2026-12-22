//! The committed fuzz seeds (`fuzz/seeds/radar-cat048`) through the entry point of the
//! `radar-cat048` fuzz target: four header bytes (the site's SAC and SIC, a window choice, the
//! clock's hour), then the bytes given to the CAT048 plot adapter. `ok-*` seeds must give at
//! least one plot and no malformed block, `refused-*` seeds at least one record and no plot,
//! `bad-*` seeds one malformed block, and every record must be accounted for.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_track::cat048::*;
use oa_track::radar::{plot_check, RadarSite};

const HOUR_NS: i64 = 3_600_000_000_000;
const WINDOWS_NS: [i64; 5] = [
    0,
    1_000_000_000,
    60_000_000_000,
    HOUR_NS,
    43_199_999_999_999,
];

fn entry(data: &[u8]) -> Cat048Counts {
    let site = RadarSite {
        lat_deg: 41.0,
        lon_deg: -88.0,
        height_m: 30.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 4_800_000_000,
        epoch_ns: 1_700_000_000_000_000_000,
        sensor: 3,
    };
    let table = RadarSiteTable::new(&[SiteSpec {
        sac: data[0],
        sic: data[1],
        site,
    }])
    .unwrap();
    let now = 19_000 * 24 * HOUR_NS + i64::from(data[3] % 24) * HOUR_NS;
    let win = SessionWindow::new(now, WINDOWS_NS[usize::from(data[2]) % WINDOWS_NS.len()]).unwrap();
    let mut out = [SensorPlot::EMPTY; 64];
    let c = cat048_to_plots(&data[4..], &table, &win, &mut out);
    for o in &out[..c.plots as usize] {
        assert_eq!(o.sensor, 3);
        assert!(plot_check(&o.plot).is_ok());
    }
    c
}

#[test]
fn every_committed_seed_is_accepted_refused_or_malformed_as_named() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/radar-cat048");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "bin"))
        .collect();
    paths.sort();
    let (mut ok, mut refused, mut bad) = (0, 0, 0);
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let data = std::fs::read(path).unwrap();
        assert!(data.len() < 64 * 1024, "{name} is over 64 KiB");
        let c = entry(&data);
        let lost = c.unknown_source
            + c.missing_position
            + c.missing_time
            + c.out_of_range
            + c.outside_window
            + c.output_full;
        assert_eq!(c.records, c.plots + lost, "{name}");
        if name.starts_with("ok-") {
            assert!(c.plots >= 1 && c.malformed_blocks == 0, "{name}: {c:?}");
            ok += 1;
        } else if name.starts_with("refused-") {
            assert!(
                c.records >= 1 && c.plots == 0 && c.malformed_blocks == 0,
                "{name}: {c:?}"
            );
            refused += 1;
        } else if name.starts_with("bad-") {
            assert_eq!(c.malformed_blocks, 1, "{name}: {c:?}");
            assert!(c.malformed.is_some(), "{name}");
            bad += 1;
        } else {
            panic!("{name}: a seed is named ok-, refused- or bad-");
        }
    }
    assert_eq!((ok, refused, bad), (10, 8, 4));
}
