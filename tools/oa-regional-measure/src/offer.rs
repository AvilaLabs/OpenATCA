//! The frames of a served session, offered to displays on the local stream (OA-DIF-056). Shell (B1, B3,
//! B7). The step hands each frame over and goes on: what a display does is no matter of the step's.

use oa_display_stream::{Config, Incoming, Server};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How often an engine that has taken a session over tries for the path. The old engine's lock can be
/// free a moment before the system has closed its socket.
const TRY_AGAIN: Duration = Duration::from_millis(10);

/// The displays of one engine, or none.
#[derive(Default)]
pub(crate) struct Offer(Arc<Mutex<State>>);

/// Where the path of an engine is.
#[derive(Default)]
enum State {
    /// It has none, or has not taken the session over.
    #[default]
    None,
    /// It is being opened. The newest frame made meanwhile is kept, for the first display that connects.
    Opening(Option<(Vec<u8>, Instant)>),
    Open(Server),
}

impl Offer {
    /// Offers at `path` from the start of a session, or not at all; an error when the path is not free.
    pub(crate) fn start(path: Option<&Path>) -> Result<Self, String> {
        let state = match path {
            Some(path) => {
                let bound = Server::bind(path, Config::default());
                State::Open(bound.map_err(|why| format!("displays: {why}"))?)
            }
            None => State::None,
        };
        Ok(Self(Arc::new(Mutex::new(state))))
    }

    /// Offers at `path` from now on, for an engine that has just taken a session over. It does not wait
    /// for the path.
    pub(crate) fn take_over(&self, path: PathBuf) {
        *lock(&self.0) = State::Opening(None);
        let state = Arc::clone(&self.0);
        std::thread::spawn(move || open(&path, &state));
    }

    /// What lets the displays and the path go at once, from another thread.
    pub(crate) fn closer(&self) -> impl FnOnce() + Send + 'static {
        let state = Arc::clone(&self.0);
        move || *lock(&state) = State::None
    }

    /// Hands `frame` to the displays that are connected, and to the next that connects.
    pub(crate) fn frame(&self, frame: &[u8]) {
        match &mut *lock(&self.0) {
            State::None => {}
            // One too long for the stream leaves the one before as the newest, as the open path does.
            State::Opening(_) if frame.len() > Config::default().max_frame => {}
            State::Opening(newest) => *newest = Some((frame.to_vec(), Instant::now())),
            State::Open(server) => server.publish(frame),
        }
    }

    /// Moves what the displays have sent since the last call to `to`.
    pub(crate) fn sent(&self, to: &mut Vec<Incoming>) {
        if let State::Open(server) = &*lock(&self.0) {
            server.take_incoming(to);
        }
    }

    /// Lets the displays and the path go, and says in one line what came of them.
    pub(crate) fn end(self) -> String {
        // An opening that has not come to its end is let go with the program.
        let stats = match std::mem::take(&mut *lock(&self.0)) {
            State::Open(server) => server.stats(),
            State::None | State::Opening(_) => Vec::new(),
        };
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

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // Nothing that is done under the lock leaves the state half made.
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens the path as soon as the engine that had it is gone, and says once why it cannot yet.
fn open(path: &Path, state: &Mutex<State>) {
    let mut said = false;
    loop {
        match Server::bind(path, Config::default()) {
            Ok(server) => {
                let mut state = lock(state);
                if let State::Opening(Some((frame, made))) = &*state {
                    server.publish_made(frame, Some(*made));
                }
                // The session may have ended meanwhile.
                if matches!(*state, State::Opening(_)) {
                    *state = State::Open(server);
                }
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
