//! The adapter's own log of its runs (OA-AUDIT-024): a line at the start and one at the end, appended
//! to a plain text file. It is no audit chain and shares no code with the engine's, so that nothing
//! that fails there can take the backup's picture with it. The picture never waits for it: a thread
//! writes the lines, and one that is not written is said on standard error.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long the end of the adapter waits for its last line.
const END_WAIT: Duration = Duration::from_millis(500);

pub struct RunLog {
    lines: Sender<String>,
    /// Closed by the writer when it has no line left.
    written: Receiver<()>,
}

impl RunLog {
    /// Opens the log at `path` with the line of the start, which has `settings`.
    pub fn start(path: PathBuf, settings: &str) -> Self {
        let (lines, queued) = channel::<String>();
        let (writing, written) = channel::<()>();
        let writer = std::thread::Builder::new().spawn(move || {
            let _writing = writing;
            for line in queued {
                if let Err(error) = append(&path, &line) {
                    not_logged(&line, &format!("{}: {error}", path.display()));
                }
            }
        });
        if let Err(error) = writer {
            not_logged("START", &error.to_string());
        }
        let log = Self { lines, written };
        log.line("START", &format!("{}\t{settings}", started_by()));
        log
    }

    /// Writes the line of the end, with how many frames were served and why it ended.
    pub fn end(self, frames: u64, reason: &str) {
        self.line("END", &format!("{frames} frames\t{reason:?}"));
        drop(self.lines);
        if self.written.recv_timeout(END_WAIT) == Err(RecvTimeoutError::Timeout) {
            not_logged("END", "the file did not take it in time");
        }
    }

    fn line(&self, what: &str, fields: &str) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let unix_ms = now.map_or(0, |at| at.as_millis());
        let line = format!("{what}\t{unix_ms}\tpid {}\t{fields}\n", std::process::id());
        // With no writer the start has said so.
        let _ = self.lines.send(line);
    }
}

fn not_logged(line: &str, why: &str) {
    let what = line.split('\t').next().unwrap_or(line);
    eprintln!("oa-dis-adapter: {what} NOT LOGGED: {why}");
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    // seal-allow: appends to the adapter's own log, and reads nothing
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    file.write_all(line.as_bytes())?;
    file.sync_data()
}

/// Who the system says runs this process: its user, and the one that logged in, which stays through
/// `su` and `sudo`. Never from a variable, which whoever starts the program can set.
fn started_by() -> String {
    let text = |name: &str| {
        // seal-allow: a /proc file that says whose process this is; never an input
        std::fs::read_to_string(format!("/proc/self/{name}")).unwrap_or_default()
    };
    let status = text("status");
    let user = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|ids| ids.split_whitespace().next())
        .unwrap_or("not known");
    let login = text("loginuid");
    let login = match login.trim() {
        "" => "not known",
        // What the system gives a process that no login started.
        "4294967295" => "not set",
        id => id,
    };
    format!("user {user}\tlogin {login}")
}
