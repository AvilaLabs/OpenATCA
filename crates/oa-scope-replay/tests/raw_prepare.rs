//! The live raw picture's two replay entry points: the bare targets of one frame and the failure
//! notice drawn over them (OA-DSP-146).
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oa_airspace::model::{empty_model, Meta};
use oa_display::core::palette;
use oa_display::traffic::{targets_columns, DEFAULT_STYLE, NO_ALT, NO_U16, T_UNCERTAIN};
use oa_scope_replay::frame::{
    replay_new, replay_prepare_raw, replay_raw_failure_banner, Replay, ReplayConfig, ReplayError,
};
use oa_scope_replay::raw::{RawObservationColumns, RAW_STALE_CUTOFF_NS};
use oa_scope_replay::rows::DEFAULT_CONVERT;

const NOW: i64 = 1_700_000_000_000_000_000;
const ORD: (i32, i32) = (419_786_000, -879_048_000);

fn replay(width: u32) -> Replay {
    let model = empty_model(Meta {
        nasr_effective: 0,
        cifp_cycle: 0,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    replay_new(
        model,
        &ReplayConfig {
            centre_lat_e7: ORD.0,
            centre_lon_e7: ORD.1,
            range_nm: 30.0,
            width,
            height: 480,
            max_targets: 8,
            style: DEFAULT_STYLE,
            convert: DEFAULT_CONVERT,
        },
    )
    .unwrap()
}

/// The reports `(address, time, latitude, longitude)` prepared for the frame at `NOW`.
fn prepare(replay: &mut Replay, rows: &[(u32, i64, i32, i32)]) -> oa_scope_replay::raw::RawStats {
    let t: Vec<i64> = rows.iter().map(|r| r.1).collect();
    let addr: Vec<u32> = rows.iter().map(|r| r.0).collect();
    let lat: Vec<i32> = rows.iter().map(|r| r.2).collect();
    let lon: Vec<i32> = rows.iter().map(|r| r.3).collect();
    let alt = vec![NO_ALT; rows.len()];
    let none = vec![NO_U16; rows.len()];
    let columns = RawObservationColumns {
        t_ns: &t,
        addr: &addr,
        lat_e7: &lat,
        lon_e7: &lon,
        alt_ft: &alt,
        gs_dkt: &none,
        track_ddeg: &none,
    };
    replay_prepare_raw(replay, &columns, NOW).unwrap()
}

fn texts(replay: &Replay) -> Vec<(String, u8)> {
    (0..replay.list.texts.x.len())
        .map(|i| {
            let start = replay.list.texts.start[i] as usize;
            let len = replay.list.texts.len[i] as usize;
            (
                replay.list.text[start..start + len].to_owned(),
                replay.list.texts.colour[i],
            )
        })
        .collect()
}

// The prepared targets are the newest report of each address, bare: no flag at all (the reducer
// marks every raw target uncertain, and the live picture clears it so no tag is drawn). A report
// exactly the cutoff old is kept and one nanosecond older is not; a position not on the globe is
// counted and not drawn; a second call replaces the first call's targets.
// REQ: OA-DSP-146
#[test]
fn the_prepared_targets_are_bare_fresh_and_replace_the_last_frame() {
    let mut r = replay(640);
    let stats = prepare(
        &mut r,
        &[
            (1, NOW, ORD.0, ORD.1),
            (2, NOW - RAW_STALE_CUTOFF_NS, ORD.0 + 1000, ORD.1),
            (3, NOW - RAW_STALE_CUTOFF_NS - 1, ORD.0 + 2000, ORD.1),
            (4, NOW, 950_000_000, 0),
        ],
    );
    assert_eq!(stats.targets_admitted, 2);
    assert_eq!(stats.stale_addresses, 1);
    assert_eq!(stats.invalid_positions, 1);
    let columns = targets_columns(&r.set);
    assert_eq!(columns.addr, [1, 2]);
    assert!(columns.flags.iter().all(|f| f & T_UNCERTAIN == 0));
    assert!(columns.flags.iter().all(|&f| f == 0), "{:?}", columns.flags);
    let again = prepare(&mut r, &[(9, NOW, ORD.0, ORD.1)]);
    assert_eq!(again.targets_admitted, 1);
    assert_eq!(targets_columns(&r.set).addr, [9]);
}

// The notice is two lines in the alert colour, the banner above its age line, centred; a line that
// does not fit the width is refused whole and the list is left as it was.
// REQ: OA-DSP-146
#[test]
fn the_failure_notice_is_two_alert_lines_and_a_line_too_wide_is_refused_whole() {
    let mut r = replay(640);
    let before = texts(&r).len();
    replay_raw_failure_banner(&mut r, "TRACKING FAILED", "NEWEST REPORT 0.0 S OLD").unwrap();
    let drawn = texts(&r);
    assert_eq!(drawn.len(), before + 2);
    assert_eq!(drawn[before].0, "TRACKING FAILED");
    assert_eq!(drawn[before + 1].0, "NEWEST REPORT 0.0 S OLD");
    assert!(drawn[before..].iter().all(|t| t.1 == palette::ALERT));
    let y = |i: usize| r.list.texts.y[i];
    assert!(
        y(before) < y(before + 1),
        "the banner is above the age line"
    );
    assert_eq!(r.list.texts.x[before], r.list.texts.x[before + 1]);

    let mut narrow = replay(640);
    let before = texts(&narrow).len();
    let wide = "X".repeat(200);
    for (banner, age) in [(wide.as_str(), "OK"), ("OK", wide.as_str())] {
        let refused = replay_raw_failure_banner(&mut narrow, banner, age);
        assert!(matches!(
            refused,
            Err(ReplayError::RawBannerDoesNotFit { .. })
        ));
        assert_eq!(texts(&narrow).len(), before);
    }
}
