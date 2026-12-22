#![no_main]
use libfuzzer_sys::fuzz_target;
use oa_asterix::{decode_block_at, visit_cat048_block, Block, BlockSummary};
use oa_track::cat048::{
    cat048_to_plots, RadarSiteTable, SensorPlot, SessionWindow, SiteSpec, MAX_RADAR_SITES,
};
use oa_track::radar::{plot_check, RadarSite};

const HOUR_NS: i64 = 3_600_000_000_000;
/// Window choices: none, 1 s, 1 min, 1 h, and just under the largest allowed.
const WINDOWS_NS: [i64; 5] = [
    0,
    1_000_000_000,
    60_000_000_000,
    HOUR_NS,
    43_199_999_999_999,
];

// Four header bytes (the one site's SAC and SIC, a window choice, the clock's hour of a fixed
// day), then raw bytes into the CAT048 plot adapter. A refusal is fine; a panic, a plot that
// fails the tracker's own check, or a record that is not accounted for is a finding.
fuzz_target!(|data: &[u8]| {
    let (Some(head), Some(body)) = (data.get(..4), data.get(4..)) else {
        return;
    };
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
    let spec = SiteSpec {
        sac: head[0],
        sic: head[1],
        site,
    };
    let Ok(table) = RadarSiteTable::new(&[spec]) else {
        return;
    };
    let now = 19_000 * 24 * HOUR_NS + i64::from(head[3] % 24) * HOUR_NS;
    let Ok(win) = SessionWindow::new(now, WINDOWS_NS[usize::from(head[2]) % WINDOWS_NS.len()])
    else {
        return;
    };
    // The non-allocating walk against the allocating decoder: the same fields and the same
    // error. A block of any other category is framed by the walk and not typed, so the walk may accept
    // one whose items the decoder refuses; it must then say which category it was.
    match decode_block_at(body, 0) {
        Ok((Block::Cat048(recs), _)) => {
            let mut i = 0;
            let walked = visit_cat048_block(body, 0, |v| {
                let r = &recs[i];
                assert_eq!(
                    (v.source, v.time_of_day, v.polar),
                    (r.source, r.time_of_day, r.polar)
                );
                assert_eq!(
                    (v.mode3a, v.flight_level, v.address),
                    (r.mode3a, r.flight_level, r.address)
                );
                i += 1;
            });
            assert!(walked.is_ok() && i == recs.len());
        }
        Err(e) => match visit_cat048_block(body, 0, |_| {}) {
            Err(walked) => assert_eq!(walked, e),
            Ok(BlockSummary::Other { cat, .. }) => assert!(cat == e.cat && cat != 48),
            Ok(walked) => panic!("the decoder refused {e:?}, the walk gave {walked:?}"),
        },
        Ok(_) => {}
    }
    let mut out = [SensorPlot::EMPTY; 64];
    let c = cat048_to_plots(body, &table, &win, &mut out);
    let refused = c.unknown_source
        + c.missing_position
        + c.missing_time
        + c.out_of_range
        + c.outside_window
        + c.output_full;
    assert_eq!(c.records, c.plots + refused);
    assert!(c.plots as usize <= out.len());
    for o in &out[..c.plots as usize] {
        assert_eq!(o.sensor, 3);
        assert!(plot_check(&o.plot).is_ok());
    }
    assert!(MAX_RADAR_SITES >= table.len());
});
