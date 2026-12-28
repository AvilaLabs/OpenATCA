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

/// Removes the directories `<prefix><pid>...` of the temporary directory whose process no
/// longer runs and that belong to this user: what a run that was stopped, or that never drops its
/// static, left behind. A directory of a process that is alive, this one included, stays. Where
/// there is no `/proc` (not Linux) nothing is removed.
pub fn remove_dead_scratch(prefix: &str) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(mine) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(prefix)) else {
                continue;
            };
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let Ok(pid) = digits.parse::<u32>() else {
                continue;
            };
            let alive = Path::new("/proc").join(digits).exists();
            let owned = entry.metadata().is_ok_and(|m| m.uid() == mine);
            if !alive && owned && pid != std::process::id() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = prefix;
}

/// The directory of this run, made at the first call, which also removes those of runs that are
/// over.
pub fn scratch() -> PathBuf {
    static FIRST: OnceLock<()> = OnceLock::new();
    FIRST.get_or_init(|| remove_dead_scratch("oa-node-check-"));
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
///
/// A node holds its engine by value, tens of kilobytes of it, and a test holds several: they are
/// boxed, and each is made in a frame of its own, or a test outgrows its thread's stack.
#[inline(never)]
pub fn node(name: &str, keep_snapshots: bool) -> Box<Node> {
    let dir = scratch().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    Box::new(
        Node::new(
            &config(name, keep_snapshots),
            runtime(),
            InputSide::in_dir(&dir),
        )
        .unwrap(),
    )
}

pub fn side(name: &str) -> InputSide {
    let dir = scratch().join(format!("{name}-side"));
    std::fs::create_dir_all(&dir).unwrap();
    InputSide::in_dir(&dir)
}

/// A node with the comparison lane, on fresh engines.
#[inline(never)]
pub fn lane_node(name: &str) -> Box<Node> {
    let dir = scratch().join(format!("{name}-lane"));
    std::fs::create_dir_all(&dir).unwrap();
    let lane = oa_node_check::Lane::new(
        &format!("openatca.org/node/zau/{name}"),
        runtime(),
        InputSide::in_dir(&dir),
        1 << 20,
    )
    .unwrap();
    Box::new(node(name, false).with_lane(lane))
}
