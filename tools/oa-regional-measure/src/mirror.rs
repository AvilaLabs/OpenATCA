//! The other machine's copy of this engine's log, as the program hears of it (OA-REG-157): with
//! `--other-copy SOCKET.answers` it takes the two numbers the sender of the log gives there, holds each frame
//! the copy is not ready for and tells the seat of a copy that says nothing. Shell (B1, B3, B7).

use crate::offer::{publish, BySeat};
use oa_display_stream::Server;
use oa_regional_session::frame_hold::{FrameHold, Looked, Offered, NO_CONFIRMATION};
use oa_regional_session::other_copy::{at_each_log, OtherCopy};
use oa_serve_witness::chair::LogCopy;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long after the sender's socket was lost the next try is.
const AGAIN: Duration = Duration::from_millis(100);
/// The longest the holder of the frames sleeps before it looks again.
const LOOKS_EVERY: Duration = Duration::from_millis(20);
/// The waits that are kept for the line at the end.
const WAITS_KEPT: usize = 100_000;

/// The frames held back, and how long each that went after a wait had waited.
#[derive(Default)]
struct Held {
    hold: Option<FrameHold>,
    since: Option<Instant>,
    waits_ms: Vec<u128>,
    given_up: usize,
}

impl Held {
    fn waited(&mut self) {
        if let Some(since) = self.since.take() {
            if self.waits_ms.len() < WAITS_KEPT {
                self.waits_ms.push(since.elapsed().as_millis());
            }
        }
    }
}

/// The copy of the log this process writes; none until the log is made.
#[derive(Default)]
pub(crate) struct Mirror {
    log: Mutex<Option<Arc<OtherCopy>>>,
    held: Mutex<Held>,
}

impl Mirror {
    /// Takes the log this process makes from now on, and hears of its copy at `socket`.
    pub(crate) fn start(socket: PathBuf) -> Arc<Self> {
        let mirror = Arc::new(Self::default());
        let logs = Arc::clone(&mirror);
        at_each_log(move |copy| {
            lock(&logs.held).hold = Some(FrameHold::new(Arc::clone(&copy)));
            *lock(&logs.log) = Some(copy);
        });
        let heard = Arc::clone(&mirror);
        std::thread::spawn(move || heard.hear(&socket));
        mirror
    }

    fn copy(&self) -> Option<Arc<OtherCopy>> {
        lock(&self.log).clone()
    }

    /// Takes each pair the sender says, for as long as the process runs.
    fn hear(&self, socket: &std::path::Path) {
        loop {
            if let Ok(mut from) = UnixStream::connect(socket) {
                let mut pair = [0; 16];
                while from.read_exact(&mut pair).is_ok() {
                    let (received, synced) = pair.split_at(8);
                    let number = |bytes: &[u8]| bytes.try_into().map_or(0, u64::from_le_bytes);
                    if let Some(copy) = self.copy() {
                        copy.received(number(received));
                        copy.on_disk(number(synced));
                    }
                }
            }
            std::thread::sleep(AGAIN);
        }
    }

    /// Has the frames go without the copy, or wait for it again (`FrameHold::wait_for_none`).
    pub(crate) fn wait_for_none(&self, none: bool) {
        if let Some(hold) = lock(&self.held).hold.as_mut() {
            hold.wait_for_none(none);
        }
    }

    /// Whether a frame made now could go at once.
    pub(crate) fn frames_may_go(&self) -> bool {
        self.copy().is_some_and(|copy| copy.frames_may_go())
    }

    /// Gives the frame just made to the displays, or holds it.
    pub(crate) fn offer(&self, frame: &[u8], server: &Server, seat: Option<&BySeat>) {
        let mut held = lock(&self.held);
        let now = Instant::now();
        let Some(hold) = held.hold.as_mut() else {
            publish(server, seat, frame, None);
            return;
        };
        match hold.offer(frame, now) {
            Offered::Send { missed } => {
                if missed {
                    server.miss();
                }
                held.waited();
                publish(server, seat, frame, None);
            }
            Offered::Kept { missed } => {
                if missed {
                    server.miss();
                }
                held.since.get_or_insert(now);
            }
        }
    }

    /// Waits for word of the copy, and not long.
    pub(crate) fn wait(&self) {
        match self.copy() {
            Some(copy) => copy.wait(LOOKS_EVERY),
            None => std::thread::sleep(LOOKS_EVERY),
        }
    }

    /// Sends the frame held, if the copy has what it shows. The caller has looked that it may serve.
    pub(crate) fn release(&self, server: &Server, seat: Option<&BySeat>) {
        let mut held = lock(&self.held);
        let Some(looked) = held.hold.as_mut().map(|hold| hold.look(Instant::now())) else {
            return;
        };
        match looked {
            Looked::Nothing => {}
            Looked::Send(frame) => {
                held.waited();
                publish(server, seat, &frame, None);
            }
            Looked::GaveUp => {
                held.since = None;
                held.given_up = held.given_up.saturating_add(1);
                server.miss();
                eprintln!("regional-scale-load: {NO_CONFIRMATION}");
            }
        }
    }

    /// The line that says how long the frames that waited did.
    pub(crate) fn line(&self) -> String {
        let held = lock(&self.held);
        let (mut waits, given_up) = (held.waits_ms.clone(), held.given_up);
        drop(held);
        waits.sort_unstable();
        let at = |per_100: usize| {
            let place = waits.len().saturating_mul(per_100) / 100;
            waits
                .get(place.min(waits.len().saturating_sub(1)))
                .copied()
                .unwrap_or(0)
        };
        format!(
            "held\tframes {}\tmiddle ms {}\t99th ms {}\tlongest ms {}\tgiven up {given_up}",
            waits.len(),
            at(50),
            at(99),
            waits.last().copied().unwrap_or(0)
        )
    }
}

impl LogCopy for Mirror {
    // With no log yet there is nothing the other could lack, so nothing is silent.
    fn quiet(&self) -> Duration {
        self.copy().map_or(Duration::ZERO, |copy| copy.quiet())
    }

    fn set_alone(&self, alone: bool) {
        if let Some(copy) = self.copy() {
            copy.set_alone(alone);
        }
    }

    fn caught_up(&self) -> bool {
        self.copy().is_some_and(|copy| copy.caught_up())
    }
}

fn lock<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing that is done under the lock leaves what it holds half made.
    held.lock().unwrap_or_else(PoisonError::into_inner)
}
