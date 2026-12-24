//! The frames of a served session, offered to displays on the local stream (OA-DIF-056). Shell (B1, B3,
//! B7). The step hands each frame over and goes on: what a display does is no matter of the step's.

use oa_display_stream::{Config, Server};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How often an engine that has taken a session over tries for the path. The old engine's lock can be
/// free a moment before the system has closed its socket.
const TRY_AGAIN: Duration = Duration::from_millis(10);

/// The displays of one engine, or none.
#[derive(Default)]
pub(crate) struct Offer {
    /// Empty until the path is open, which an engine that takes over does only then.
    server: Arc<OnceLock<Server>>,
}

impl Offer {
    /// Offers at `path` from the start of a session, or not at all; an error when the path is not free.
    pub(crate) fn start(path: Option<&Path>) -> Result<Self, String> {
        let server = OnceLock::new();
        if let Some(path) = path {
            let bound = Server::bind(path, Config::default());
            let _ = server.set(bound.map_err(|why| format!("displays: {why}"))?);
        }
        Ok(Self {
            server: Arc::new(server),
        })
    }

    /// Offers at `path` from now on, for an engine that has just taken a session over. It does not wait
    /// for the path.
    pub(crate) fn take_over(&self, path: PathBuf) {
        let server = Arc::clone(&self.server);
        std::thread::spawn(move || open(&path, &server));
    }

    /// Hands `frame` to the displays that are connected. What they have sent is let go: this program
    /// takes no entries, and no reports.
    pub(crate) fn frame(&self, frame: &[u8]) {
        if let Some(server) = self.server.get() {
            server.publish(frame);
            server.take_incoming(&mut Vec::new());
        }
    }

    /// Lets the displays and the path go, and says in one line what came of them.
    pub(crate) fn end(self) -> String {
        let stats = self.server.get().map(Server::stats).unwrap_or_default();
        let sum =
            |of: fn(&oa_display_stream::DisplayStats) -> u64| stats.iter().map(of).sum::<u64>();
        format!(
            "displays\t{}\tgone {}\tframes sent {}\tframes lost {}",
            stats.len(),
            sum(|s| u64::from(!s.connected)),
            sum(|s| s.sent),
            sum(|s| s.dropped + s.oversize)
        )
    }
}

/// The line that says where the frames are offered.
pub(crate) fn where_line(path: Option<&Path>) -> String {
    path.map_or_else(
        || "offers\tno frames to displays".to_owned(),
        |path| format!("offers\tframes to displays at {}", path.display()),
    )
}

/// Opens the path as soon as the engine that had it is gone, and says once why it cannot yet.
fn open(path: &Path, server: &OnceLock<Server>) {
    let mut said = false;
    loop {
        match Server::bind(path, Config::default()) {
            Ok(bound) => {
                let _ = server.set(bound);
                return;
            }
            Err(why) => {
                if !said {
                    eprintln!("displays: {why}");
                    said = true;
                }
                if why.kind() != ErrorKind::AddrInUse {
                    return;
                }
            }
        }
        std::thread::sleep(TRY_AGAIN);
    }
}
