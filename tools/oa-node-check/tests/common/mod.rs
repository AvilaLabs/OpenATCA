//! A real recording run through the session once per test binary: the committed five-minute ZAU
//! excerpt, converted and run through the CLI path with its input log, which the nodes then read.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use oa_node_check::{read_inputs, Node, NodeConfig};
use oa_regional_session::cli::{
    replay_runtime, run_session_with_radar, ModelSource, MsawSource, RecordedHourWindow,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log::{InputSide, LogInput};
use oa_regional_session::recordings_cli::convert_recorded_hour_window_scoped;
use oa_regional_session::recordings_reader::{RecordingInput, RecordingSource};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const SECOND: i64 = 1_000_000_000;
pub const FROM_NS: i64 = 1_794_690_000 * SECOND;
/// Seconds of the excerpt the tests run: the whole five minutes, which is 60 windows of 5 s.
pub const SECONDS: i64 = 300;

pub fn options() -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::RecordedHourRendered,
        recorded_hour: Some(RecordedHourWindow::new(FROM_NS, FROM_NS + SECONDS * SECOND).unwrap()),
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
    }
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-node-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The log of the run, written once.
pub fn log_path() -> &'static Path {
    static LOG: OnceLock<PathBuf> = OnceLock::new();
    LOG.get_or_init(|| {
        let dir = scratch();
        let recording = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
        let status = dir.join("status.oaf");
        let mut frame = vec![0; oa_feed::HEADER_LEN + oa_feed::TRAILER_LEN + 16];
        let len = oa_feed::encode_frame(
            &mut frame,
            oa_feed::Kind::Status as u8,
            0,
            0,
            FROM_NS,
            FROM_NS / 1_000_000,
            b"synthetic status",
        )
        .unwrap();
        frame.truncate(len);
        std::fs::write(&status, frame).unwrap();
        let converted = convert_recorded_hour_window_scoped(
            &[
                RecordingInput {
                    source: RecordingSource::Adsb,
                    path: recording,
                },
                RecordingInput {
                    source: RecordingSource::Sfdps,
                    path: status,
                },
            ],
            *b"ZAU1",
            (FROM_NS, FROM_NS + SECONDS * SECOND),
            None,
        )
        .unwrap();
        let log = dir.join("input.oalog");
        run_session_with_radar(
            SessionInput {
                bytes: converted.normalized_tsv.as_bytes(),
                radar: None,
                input_log: Some(&log),
            },
            &dir.join("out"),
            &ModelSource::Synthetic,
            &MsawSource::Disabled,
            None,
            options(),
            None,
        )
        .unwrap();
        log
    })
}

/// A fresh engine built the way the recorded run built it.
pub fn runtime() -> oa_regional_session::runtime::RegionalRuntime {
    replay_runtime(&ModelSource::Synthetic, &MsawSource::Disabled, options()).unwrap()
}

/// The recorded inputs, in order.
pub fn inputs() -> &'static Vec<LogInput> {
    static INPUTS: OnceLock<Vec<LogInput>> = OnceLock::new();
    INPUTS.get_or_init(|| read_inputs(log_path(), &runtime()).unwrap())
}

pub fn config(name: &str, keep_snapshots: bool) -> NodeConfig {
    NodeConfig {
        origin: format!("openatca.org/node/zau/{name}"),
        capacity: 1 << 16,
        keep_snapshots,
    }
}

/// A node on a fresh engine. Each node keeps its own audit directory, as a replay does.
pub fn node(name: &str, keep_snapshots: bool) -> Node {
    let dir = scratch().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    Node::new(
        &config(name, keep_snapshots),
        runtime(),
        InputSide::in_dir(&dir),
    )
    .unwrap()
}

pub fn side(name: &str) -> InputSide {
    let dir = scratch().join(format!("{name}-side"));
    std::fs::create_dir_all(&dir).unwrap();
    InputSide::in_dir(&dir)
}

/// A node with the comparison lane, on fresh engines.
pub fn lane_node(name: &str) -> Node {
    let dir = scratch().join(format!("{name}-lane"));
    std::fs::create_dir_all(&dir).unwrap();
    let lane = oa_node_check::Lane::new(
        &format!("openatca.org/node/zau/{name}"),
        runtime(),
        InputSide::in_dir(&dir),
        1 << 20,
    )
    .unwrap();
    node(name, false).with_lane(lane)
}
