//! The memory the 10,000-track scale profile reserves at start, from the start-time guard's own
//! table visitor (`memory_guard`), per table group and in total. Only capacities are read.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_regional_session::memory_guard::{reserved_bytes, Prefault, ReservedTables};
use oa_regional_session::runtime::{regional_new_with_profile, RegionalRunProfile};
use oa_regional_session::surveillance::{frame_drain_rows, SurveillanceConfig, MAX_OFFLINE_TRACKS};

fn reserved_by_group(profile: RegionalRunProfile) -> (Vec<(String, usize)>, usize) {
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut runtime = regional_new_with_profile(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 390_000_000,
            centre_lon_e7: -960_000_000,
            range_nm: 1_600.0,
        },
        profile,
    )
    .unwrap();
    let mut groups: Vec<(String, usize)> = Vec::new();
    runtime.visit_tables(&mut |name: &'static str, table: &mut dyn Prefault| {
        let group = name.split('.').next().unwrap_or(name).to_string();
        let bytes = table.reserved_bytes();
        match groups.iter_mut().find(|(g, _)| *g == group) {
            Some(entry) => entry.1 += bytes,
            None => groups.push((group, bytes)),
        }
    });
    let total = reserved_bytes(&mut runtime);
    (groups, total)
}

// Bytes of one tracker output row: the sum of the 19 columns' element sizes.
const DRAIN_ROW_BYTES: usize = 101;

// REQ: OA-REG-063
#[test]
fn the_scale_profile_reserves_one_frame_of_tracker_output_rows() {
    let (groups, total) = reserved_by_group(RegionalRunProfile::scale_tracks());
    for (group, bytes) in &groups {
        println!("reserved {group}\t{bytes}");
    }
    println!("reserved total\t{total}");
    let drain = groups.iter().find(|(g, _)| g == "drain").unwrap().1;
    assert_eq!(
        drain,
        frame_drain_rows(MAX_OFFLINE_TRACKS) * DRAIN_ROW_BYTES
    );
    assert_eq!(drain, 2_068_480);
    assert_eq!(total, groups.iter().map(|(_, b)| b).sum::<usize>());
}
