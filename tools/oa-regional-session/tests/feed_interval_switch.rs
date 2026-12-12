//! The switch that keeps the feed's expected interval off for a measurement (row w2-62,
//! OA-TRK-012), and the figures the runtime gives for it. The switch is set for the whole process,
//! so one test makes both runs, the one without it first.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::runtime::{regional_new, regional_step, RegionalRuntime};
use oa_regional_session::surveillance::{set_measurement_no_feed_interval, SurveillanceConfig};
use oa_regional_session::{parse_event_line, ReceiptBatch};

const SECOND: i64 = 1_000_000_000;

fn runtime() -> RegionalRuntime {
    let model = synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    regional_new(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 90.0,
        },
    )
    .unwrap()
}

/// Six aircraft reporting once a second for 25 s: 150 gaps of 1 s, so a figure from the 17th second.
fn feed(runtime: &mut RegionalRuntime) {
    let mut n = 0;
    for second in 1..=25_i64 {
        let t = second * SECOND;
        let events = (0..6_u32)
            .map(|k| {
                n += 1;
                parse_event_line(&format!(
                    "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t{}\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tABC10{k}",
                    0,
                    0xabc100 + k,
                    410_000_000 + 10_000 * i64::from(k),
                ))
                .unwrap()
            })
            .collect();
        regional_step(
            runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap();
    }
}

// REQ: OA-TRK-012
#[test]
fn the_runtime_gives_the_feeds_figures_and_the_switch_takes_them_away() {
    let mut on = runtime();
    assert_eq!(on.feed_expected_interval(), (0, 0));
    assert_eq!(on.feed_hold_counts(), (0, 0, 0));
    assert_eq!(on.rate_stats().pairs(), (0, 0));
    feed(&mut on);
    // 1 s is the lower edge of its bin: read, not held.
    assert_eq!(on.feed_expected_interval(), (SECOND, 0));
    let (low, high, reads) = on.feed_hold_counts();
    assert_eq!((low, high), (0, 0));
    assert!(reads >= 5, "{reads}");
    let (pairs, with_rates) = on.rate_stats().pairs();
    assert_eq!(pairs, 6 * 24);
    assert!(with_rates <= pairs);
    assert!(on.rate_stats().gap_quantile_s(1, 2).is_some());
    set_measurement_no_feed_interval();
    let mut off = runtime();
    feed(&mut off);
    assert_eq!(off.feed_expected_interval(), (0, 0));
    assert_eq!(off.feed_hold_counts(), (0, 0, 0));
    // The pairs of reports are measured whatever the switch.
    assert_eq!(off.rate_stats().pairs().0, 6 * 24);
}
