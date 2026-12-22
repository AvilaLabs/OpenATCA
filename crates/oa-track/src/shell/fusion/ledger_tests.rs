//! The small counting steps of the ledger of reports (OA-DSP-146), each with exact values: what
//! a decision kind adds to, what a report's ending adds to, what a lost event adds to, and the
//! counts of plots refused at the offer or late. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar::NONE_CODE;
use crate::types::DEFAULT_CONFIG;

const SITE: RadarSite = RadarSite {
    lat_deg: 41.976_940_27,
    lon_deg: -87.908_149_72,
    height_m: 207.0,
    sigma_range_m: 70.0,
    sigma_az_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    period_ns: 4_800_000_000,
    epoch_ns: 0,
    sensor: 1,
};

fn plot(time_ns: i64, range_m: f64) -> RadarPlot {
    RadarPlot {
        time_ns,
        range_m,
        az_deg: 90.0,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: NO_ADDR,
        mode_a: NONE_CODE,
        primary_only: false,
    }
}

fn fusion() -> (Fusion, TrackOutput) {
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    (
        fusion_new_network(&cfg, &sites).unwrap(),
        output_new(1 << 16),
    )
}

// Each decision kind adds one to its own count and to no other.
// REQ: OA-DSP-146
#[test]
fn each_decision_kind_adds_one_to_its_own_count_only() {
    let kinds = [
        D_APPLY,
        D_HELD,
        D_REFUSED,
        D_MISMATCH,
        D_DEFERRED,
        D_UNASSIGNED,
        D_UNAPPLIED,
        D_SUPERSEDED,
    ];
    for (i, kind) in kinds.into_iter().enumerate() {
        let mut st = FusionStats::default();
        tally_kind(&mut st, kind);
        tally_kind(&mut st, kind);
        let counts = [
            st.plots_decided_apply,
            st.plots_decided_held,
            st.plots_decided_refused,
            st.plots_decided_mismatch,
            st.plots_decided_deferred,
            st.plots_decided_unassigned,
            st.plots_decided_unknown,
            st.plots_decided_superseded,
        ];
        let mut want = [0u64; 8];
        want[i] = 2;
        assert_eq!(counts, want, "kind {kind}");
    }
}

// A report whose tracker mark moved is applied; one whose mark did not is unexplained.
// REQ: OA-DSP-146
#[test]
fn an_ending_is_applied_when_the_mark_moved_and_unexplained_when_it_did_not() {
    let (mut applied, mut unexplained) = (5u64, 7u64);
    note_ending(&mut applied, &mut unexplained, 10, 11);
    assert_eq!((applied, unexplained), (6, 7));
    note_ending(&mut applied, &mut unexplained, 11, 11);
    note_ending(&mut applied, &mut unexplained, 11, 11);
    assert_eq!((applied, unexplained), (6, 9));
}

// A lost event adds to the full count and to its own kind's; a kept one adds to none.
// REQ: OA-DSP-146
#[test]
fn a_lost_event_is_counted_once_for_its_kind() {
    for (src, adsb, plots) in [(0u8, 1u64, 0u64), (1, 0, 1), (2, 0, 0)] {
        let mut st = FusionStats {
            adsb_scratch_lost: 3,
            plots_scratch_lost: 4,
            ..FusionStats::default()
        };
        let mut full = 10u64;
        note_event_lost(&mut st, &mut full, true, src);
        assert_eq!(
            (full, st.adsb_scratch_lost, st.plots_scratch_lost),
            (11, 3 + adsb, 4 + plots),
            "src {src}"
        );
        note_event_lost(&mut st, &mut full, false, src);
        assert_eq!(
            (full, st.adsb_scratch_lost, st.plots_scratch_lost),
            (11, 3 + adsb, 4 + plots),
            "src {src} kept"
        );
    }
}

// Plots the offer refuses are each counted as offered and as refused at the offer.
// REQ: OA-DSP-146
#[test]
fn plots_refused_at_the_offer_are_counted_each() {
    let (mut f, _) = fusion();
    let bad = [plot(2_000_000_000, f64::NAN), plot(3_000_000_000, f64::NAN)];
    fusion_plots(&mut f, 0, &bad);
    fusion_plots(&mut f, 0, &[plot(4_000_000_000, 1.0e12)]);
    let st = *fusion_stats(&f);
    assert_eq!((st.plots_in, st.plots_refused), (3, 3));
    assert_eq!(st.plots_offer_refused, 3);
    assert_eq!(fusion_plots_unaccounted(&f), 0);
}

// Plots offered for a bucket already closed are counted late, as plots, each.
// REQ: OA-DSP-146
#[test]
fn plots_for_a_closed_bucket_are_counted_late_each() {
    let (mut f, mut out) = fusion();
    fusion_advance(&mut f, 20_000_000_000, &mut out);
    let old = [
        plot(2_000_000_000, 50_000.0),
        plot(2_100_000_000, 51_000.0),
        plot(2_200_000_000, 52_000.0),
    ];
    fusion_plots(&mut f, 0, &old);
    fusion_advance(&mut f, 30_000_000_000, &mut out);
    let st = *fusion_stats(&f);
    assert_eq!(st.plots_late, 3, "{st:?}");
    assert_eq!(st.adsb_late, 0);
    assert_eq!(fusion_plots_unaccounted(&f), 0, "{st:?}");
}
