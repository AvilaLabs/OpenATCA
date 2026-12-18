//! A run that stops while an alert is held (row w2-67): the record keeps the episode.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::whole_nas::{run_whole_nas_days_with_plans, WholeNasConfig};
use oa_regional_input::recordings::test_support::{adsb_frame, encode_adsb_frame, valid_adsb_row};
use std::io::Write;
use std::path::PathBuf;

const SECOND: i64 = 1_000_000_000;
const DAY_8: i64 = 1_796_688_000 * SECOND;
/// Longitude change of 450 knots in a second, 1e-7 degree, at this latitude.
const STEP: i32 = 27_900;

/// A clip of `seconds` frames of two aircraft at 35,000 ft on parallel tracks 220 m apart that
/// meet head on after 72 s: the pair is in conflict as they meet, and the conflict lapses as they part.
fn write_clip(dir: &std::path::Path, seconds: i64) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("zjx-2026.12.08.oaf");
    let mut file = std::fs::File::create(&path).unwrap();
    for n in 0..seconds {
        let time = DAY_8 + n * SECOND;
        let step = i32::try_from(n).unwrap();
        let mut east = valid_adsb_row(time, 0xA0_0001, 419_000_000, -875_000_000 + STEP * step);
        east.track_ddeg = 900;
        let mut west = valid_adsb_row(time, 0xA0_0002, 419_020_000, -871_000_000 - STEP * step);
        west.track_ddeg = 2_700;
        let frame = adsb_frame(
            1,
            0,
            u64::try_from(n + 1).unwrap(),
            time,
            None,
            0,
            &[east, west],
        )
        .unwrap();
        file.write_all(&encode_adsb_frame(&frame).unwrap()).unwrap();
    }
    file.sync_all().unwrap();
    let source = format!(
        "oa-adsb-clip source\nwindow_from_unix_ns: {}\nwindow_to_unix_ns: {}\n",
        DAY_8,
        DAY_8 + 86_400 * SECOND
    );
    std::fs::write(dir.join("zjx-2026.12.08.oaf.source"), source).unwrap();
    path
}

// Derivation: the two aircraft meet at about 72 s and are 25 km apart 30 s later, so the conflict
// has lapsed, but the session holds the alert for 120 s (`CA_ALERT_HOLD_NS`) before it finishes it
// into the log, and shows it only for the first 3 s. A run of 110 s stops 38 s after the meeting:
// no alert is closed and none is shown, so before this change the record held no line of the
// episode. It holds one, in state `held`, whose start and addresses are the pair's.
// REQ: OA-REG-097
#[test]
fn a_run_that_stops_while_an_alert_is_held_records_the_episode() {
    let dir = std::env::temp_dir().join(format!("oa-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let clip = write_clip(&dir, 110);
    let record = dir.join("record");
    std::fs::create_dir_all(&record).unwrap();
    let config = WholeNasConfig {
        record: Some(record.clone()),
        grade_files: true,
        ..WholeNasConfig::default()
    };
    run_whole_nas_days_with_plans(&config, &[clip], &[], None).unwrap();
    // seal-allow: test reads the alerts file it wrote in its temp dir
    let alerts = std::fs::read_to_string(record.join("alerts.tsv")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let lines: Vec<&str> = alerts.lines().skip(1).collect();
    assert_eq!(lines.len(), 1, "{alerts}");
    let cols: Vec<&str> = lines[0].split('\t').collect();
    assert_eq!(cols[..3], ["held", "10485761", "10485762"], "{alerts}");
    let (start, end): (i64, i64) = (cols[3].parse().unwrap(), cols[4].parse().unwrap());
    assert!(end < DAY_8 + 108 * SECOND && end - start > 0, "{alerts}");
}
