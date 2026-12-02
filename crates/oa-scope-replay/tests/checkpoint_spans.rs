//! A replay checkpoint is a working replay: it has room to record the block rows of a frame.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_airspace::model::{empty_model, Meta};
use oa_display::traffic::{block_span, DEFAULT_STYLE};
use oa_scope_replay::frame::{replay_checkpoint, replay_new, ReplayConfig};
use oa_scope_replay::rows::DEFAULT_CONVERT;

#[test]
fn a_checkpoint_of_a_replay_is_made_and_has_no_recorded_blocks() {
    let model = empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [1; 32],
        cifp_sha256: [2; 32],
    });
    let replay = replay_new(
        model,
        &ReplayConfig {
            centre_lat_e7: 419_786_000,
            centre_lon_e7: -879_048_000,
            range_nm: 30.0,
            width: 800,
            height: 360,
            max_targets: 4,
            style: DEFAULT_STYLE,
            convert: DEFAULT_CONVERT,
        },
    )
    .unwrap();
    let checkpoint = replay_checkpoint(&replay).expect("a checkpoint is made");
    assert_eq!(checkpoint.set, replay.set);
    assert_eq!(block_span(&checkpoint.spans, 0), None);
}
