//! A real recording run through the session once per test binary: the committed five-minute ZAU
//! excerpt, converted and run through the CLI path with its input log, which the nodes then read.
#![allow(
    dead_code,
    unused_imports,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use oa_node_check::excerpt;
use oa_node_check::{read_inputs, Node, NodeConfig};
use oa_regional_session::cli::RegionalSessionOptions;
use oa_regional_session::input_log::{InputSide, LogInput};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub use excerpt::{FROM_NS, SECONDS};

pub fn options() -> RegionalSessionOptions {
    excerpt::options().unwrap()
}

/// The committed recording, from this crate's place in the repository.
fn recording() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(excerpt::RECORDING_DIR)
        .join(excerpt::RECORDING)
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-node-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The log of the run, written once.
pub fn log_path() -> &'static Path {
    static LOG: OnceLock<PathBuf> = OnceLock::new();
    LOG.get_or_init(|| excerpt::write_log(&recording(), &scratch()).unwrap())
}

/// A fresh engine built the way the recorded run built it.
pub fn runtime() -> oa_regional_session::runtime::RegionalRuntime {
    excerpt::runtime().unwrap()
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
