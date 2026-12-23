//! The committed five-minute ZAU excerpt run as a node (shell, docs/NODE_NETWORK.md section 6b):
//! the recording is converted and run through the session's own path to its input log, the log is
//! read back, and one node with its comparison lane consumes it. The tests, `oa-node-checkpoints`
//! and the cross-architecture check in CI all take the excerpt from here, so they run the same
//! thing.

use crate::{read_inputs, reconcile_ready, Lane, Node, NodeConfig};
use oa_record::CheckpointBody;
use oa_regional_session::cli::{
    replay_runtime, run_session_with_radar, ModelSource, MsawSource, RecordedHourWindow,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{InputSide, LogInput};
use oa_regional_session::recordings_cli::convert_recorded_hour_window_scoped;
use oa_regional_session::recordings_reader::{RecordingInput, RecordingSource};
use oa_regional_session::runtime::RegionalRuntime;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
/// The first receipt time of the excerpt, nanoseconds since the epoch.
pub const FROM_NS: i64 = 1_794_690_000 * SECOND;
/// Seconds of the excerpt that are run: the whole five minutes, which is 60 windows of 5 s.
pub const SECONDS: i64 = 300;
/// The recording's file name, which the checkpoint file names (never its path).
pub const RECORDING: &str = "zau-2026.11.14-2100-2105Z.oaf";
/// The origin line of the node's checkpoints; the checkpoint file does not carry it.
const ORIGIN: &str = "openatca.org/node/zau/excerpt";

/// The session options the excerpt is run with.
pub fn options() -> Result<RegionalSessionOptions, String> {
    Ok(RegionalSessionOptions {
        profile: RegionalCliProfile::RecordedHourRendered,
        recorded_hour: Some(RecordedHourWindow::new(
            FROM_NS,
            FROM_NS + SECONDS * SECOND,
        )?),
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    })
}

/// A fresh engine built the way the recorded run built it.
pub fn runtime() -> Result<RegionalRuntime, String> {
    replay_runtime(&ModelSource::Synthetic, &MsawSource::Disabled, options()?)
}

/// Where the recording is in the repository, from its root. The caller says where the root is: a
/// path taken from the build here would put the build directory into the program, and two builds
/// of one commit would then differ.
pub const RECORDING_DIR: &str = "testdata/adsblol";

/// What a node with its comparison lane closed over the excerpt: its checkpoints for each window,
/// oldest first.
// A7.2: cold struct, size guard waived: one per run
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoints {
    pub live: Vec<CheckpointBody>,
    pub lane: Vec<CheckpointBody>,
}

/// Converts `recording`, the committed file [`RECORDING`], and runs the session over it, writing
/// its input log to `dir/input.oalog`, and returns the log's path. `dir` is made if it is missing and must not
/// hold a log already.
pub fn write_log(recording: &Path, dir: &Path) -> Result<PathBuf, String> {
    if recording.file_name().and_then(|name| name.to_str()) != Some(RECORDING) {
        return Err(format!("{}: not {RECORDING}", recording.display()));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // The guard refuses a sealed path before anything reads it, as it does for every program.
    oa_sealed::open(recording).map_err(|e| format!("{}: {e:?}", recording.display()))?;
    // The converter wants both streams: the second is a status-only frame.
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
    .ok_or("the status frame did not encode")?;
    frame.truncate(len);
    std::fs::write(&status, frame).map_err(|e| format!("{}: {e}", status.display()))?;
    let converted = convert_recorded_hour_window_scoped(
        &[
            RecordingInput {
                source: RecordingSource::Adsb,
                path: recording.to_path_buf(),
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
    .map_err(|e| format!("conversion: {e:?}"))?;
    let log = dir.join("input.oalog");
    if log.exists() {
        return Err(format!(
            "{}: the directory already holds a run",
            dir.display()
        ));
    }
    run_session_with_radar(
        SessionInput {
            bytes: converted.normalized_tsv.as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options()?,
        None,
    )?;
    Ok(log)
}

/// One node with its comparison lane, on fresh engines, whose audit files go to `dir`.
pub fn lane_node(dir: &Path) -> Result<Node, String> {
    let node_dir = dir.join("node");
    let lane_dir = dir.join("lane");
    for d in [&node_dir, &lane_dir] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let config = NodeConfig {
        origin: ORIGIN.to_owned(),
        capacity: 1 << 16,
        keep_snapshots: false,
    };
    let lane = Lane::new(ORIGIN, runtime()?, InputSide::in_dir(&lane_dir), 1 << 20)
        .map_err(|e| format!("comparison lane: {e:?}"))?;
    let node = Node::new(&config, runtime()?, InputSide::in_dir(&node_dir))
        .map_err(|e| format!("node: {e:?}"))?;
    Ok(node.with_lane(lane))
}

/// Sets the clock readings of every cutoff to zero. The session stamps each cutoff with the wall
/// and monotonic clock of the machine that ran it, for its entry audit records. They are readings
/// of that run and not part of the recording: two runs of the session over the same recording
/// differ in them, so in the leaf hash of every cutoff, and so in the live lane's root and input
/// hash. The engine's picture does not depend on them (no controller entry is made in the
/// excerpt, and the state hashes of two runs are the same either way).
pub fn without_clock_readings(inputs: &mut [LogInput]) {
    for input in inputs {
        if let LogInput::Step { stamp, .. } | LogInput::StepPerformance { stamp, .. } = input {
            *stamp = Stamp::default();
        }
    }
}

/// Runs the whole excerpt: writes its log under `dir` ([`write_log`]) and has a node consume it
/// ([`run_log`]). `dir` must be new: the log is written there and the node's audit files beside
/// it.
pub fn run(recording: &Path, dir: &Path) -> Result<Checkpoints, String> {
    let log = write_log(recording, dir)?;
    run_log(&log, dir)
}

/// Has one node with its comparison lane consume the log of the excerpt, reconciling the lane
/// after each input, with the clock readings of the run that wrote it set aside
/// ([`without_clock_readings`]). The node's audit files go to `dir`, which must not hold
/// another node's.
pub fn run_log(log: &Path, dir: &Path) -> Result<Checkpoints, String> {
    let mut inputs = read_inputs(log, &runtime()?)?;
    without_clock_readings(&mut inputs);
    let mut node = lane_node(dir)?;
    for input in &inputs {
        node.consume(input).map_err(|e| format!("node: {e:?}"))?;
        reconcile_ready(&mut [&mut node]).map_err(|e| format!("lane: {e:?}"))?;
    }
    Ok(Checkpoints {
        live: node.checkpoints(),
        lane: node.lane().map(Lane::checkpoints).unwrap_or_default(),
    })
}
