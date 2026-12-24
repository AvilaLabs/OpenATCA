//! The input log of the committed excerpt, made once per test program, and folders that are removed.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use oa_node_check::excerpt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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
