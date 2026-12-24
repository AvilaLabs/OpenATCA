//! The input log of the committed excerpt, made once per test program, folders that are removed, and
//! nodes as real processes.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use oa_node_check::excerpt;
use std::fs::{read_to_string, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A folder of this process under the temporary directory, removed when it goes out of use.
pub struct Fresh(pub PathBuf);

impl Fresh {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-node-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes the excerpt's input log to `to`. The session's frames, 600 MB of them, are not kept.
pub fn input_log(to: &Path) {
    static LOG: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = LOG.get_or_init(|| {
        let scratch = Fresh::new("session");
        let recording = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(excerpt::RECORDING_DIR)
            .join(excerpt::RECORDING);
        let log = excerpt::write_log(&recording, &scratch.path("run")).unwrap();
        std::fs::read(log).unwrap()
    });
    std::fs::write(to, bytes).unwrap();
}

/// No test waits for a time: each waits for what it asks for, and this long at most.
const LIMIT: Duration = Duration::from_secs(300);

/// A process that is killed when a test ends, a test that fails included.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Makes the input log in `dir`, and says when a recording begins that begins `starts_in_s` from now.
pub fn begins_in(dir: &Fresh, starts_in_s: i64) -> i64 {
    input_log(&dir.path("input.oalog"));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(now.as_millis()).unwrap() + starts_in_s * 1_000
}

/// The settings of the node `name` of `dir`, which is `member` of `members`. Its recording begins at
/// `time_zero_ms` and is played at four times its speed, and `start_and_network` is
/// the rest of the file.
pub fn settings(
    dir: &Fresh,
    name: &str,
    (member, members): (usize, usize),
    time_zero_ms: i64,
    start_and_network: &str,
) -> PathBuf {
    let file = dir.path(&format!("{name}.conf"));
    let text = format!(
        "member = {member}\nmembers = {members}\ndirectory = {}\ninput_log = {}\ntime_zero_ms = {time_zero_ms}\nrate = 4\n{start_and_network}",
        dir.path(name).display(),
        dir.path("input.oalog").display()
    );
    std::fs::write(&file, text).unwrap();
    file
}

pub fn started(mut command: Command, out: &Path) -> Running {
    let out = File::create(out).unwrap();
    let child = command
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn();
    Running(child.unwrap())
}

pub fn node(file: &Path, out: &Path) -> Running {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oa-node"));
    command.arg("run").arg(file);
    started(command, out)
}

pub fn text(path: &Path) -> String {
    read_to_string(path).unwrap_or_default()
}

pub fn wait_for(what: &str, out: &Path, mut there: impl FnMut() -> bool) {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < LIMIT, "no {what}: {}", text(out));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The whole lines of the file of checkpoints in the node's folder that are of a lane.
pub fn lines(folder: &Path, lane: &str) -> Vec<String> {
    let text = text(&folder.join("checkpoints.txt"));
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    of_lane(whole, lane)
}

/// The lines of a lane in the committed file of the excerpt.
pub fn golden(lane: &str) -> Vec<String> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../oa-node-check/tests/golden/excerpt.checkpoints");
    of_lane(&read_to_string(file).unwrap(), lane)
}

fn of_lane(text: &str, lane: &str) -> Vec<String> {
    let lines = text.lines().filter(|l| l.starts_with(lane));
    lines.map(str::to_owned).collect()
}
