//! The wake a loop waits on: rung by the writers when a row result is published or a cutoff has
//! become durable or failed, so the loop looks again at once instead of after a sleep. Shell.
//!
//! The wake is a local socket pair (std, no unsafe): a ring writes one byte to one end, a wait
//! reads the other with a timeout, and a loop that already waits on a file descriptor (the input
//! device) polls [`LoopWake::raw_fd`] with it. A ring never waits: the write end does not block, and
//! rings are coalesced, so a byte or two is held however often the writers ring.
//!
//! The wake carries no state. A ring that is lost, or that comes early or twice, does no harm:
//! every wait has a timeout (the nearest deadline of what the loop waits for), and the loop reads
//! the state itself after each return, never from the wake. The order that keeps a ring from being
//! missed is the waiter's: it takes the bytes held, clears the coalescing flag, and only then reads
//! the state; a ring before the clear is seen in the state, and a ring after it leaves a byte and
//! the next wait returns at once.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long a wait lasts when the system gave no socket pair: the shortest the wait can honestly
/// be. It is the one place a wait is a sleep, and it only exists when file descriptors ran out.
const NO_SOCKET_WAIT: Duration = Duration::from_millis(1);

/// The shortest timeout a socket read takes (a zero timeout is an error).
const MIN_WAIT: Duration = Duration::from_micros(50);

/// The ends of the pair, when there is one.
struct Ends {
    ring: UnixStream,
    wait: UnixStream,
}

/// A wake. A7.2: cold struct; one per log.
pub struct LoopWake {
    ends: Option<Ends>,
    /// Whether a ring has written its byte that no wait has taken.
    rung: AtomicBool,
    /// Tests: rings are lost, as a wake that never reaches its waiter.
    #[cfg(test)]
    muted: AtomicBool,
}

impl LoopWake {
    /// A wake. Without a socket pair (descriptors exhausted) a wait is a one millisecond sleep.
    pub fn new() -> Self {
        let ends = UnixStream::pair().ok().and_then(|(ring, wait)| {
            ring.set_nonblocking(true).ok()?;
            Some(Ends { ring, wait })
        });
        Self {
            ends,
            rung: AtomicBool::new(false),
            #[cfg(test)]
            muted: AtomicBool::new(false),
        }
    }

    /// Wakes the waiter. Never waits; writes nothing while an earlier ring has not been taken.
    pub fn ring(&self) {
        #[cfg(test)]
        if self.muted.load(Ordering::Acquire) {
            return;
        }
        let Some(ends) = self.ends.as_ref() else {
            return;
        };
        if self.rung.swap(true, Ordering::AcqRel) {
            return;
        }
        // A full buffer or a closed peer is no harm: the byte is already there, or nobody waits.
        let _ = (&ends.ring).write(&[1]);
    }

    /// Waits for a ring or `timeout`, whichever is first, and takes what was rung. Returns
    /// whether it was rung; the caller reads the state either way.
    pub fn wait(&self, timeout: Duration) -> bool {
        let Some(ends) = self.ends.as_ref() else {
            std::thread::sleep(timeout.min(NO_SOCKET_WAIT));
            return false;
        };
        let _ = ends.wait.set_nonblocking(false);
        let _ = ends.wait.set_read_timeout(Some(timeout.max(MIN_WAIT)));
        let mut byte = [0u8; 1];
        let rung = matches!((&ends.wait).read(&mut byte), Ok(n) if n > 0);
        self.take();
        rung
    }

    /// Tests: from now on every ring is lost.
    #[cfg(test)]
    pub(crate) fn mute(&self) {
        self.muted.store(true, Ordering::Release);
    }

    /// Takes what was rung without waiting, for a loop that waited on [`LoopWake::raw_fd`] elsewhere.
    pub fn take(&self) {
        self.take_with(|| ());
    }

    /// [`LoopWake::take`], with what happens between its two halves. The bytes go first and the
    /// flag after them: the other way round, a ring in between would lose its byte and leave the
    /// flag set, and no later ring would write one.
    fn take_with(&self, between: impl FnOnce()) {
        if let Some(ends) = self.ends.as_ref() {
            let _ = ends.wait.set_nonblocking(true);
            let mut buffer = [0u8; 8];
            while matches!((&ends.wait).read(&mut buffer), Ok(n) if n > 0) {}
        }
        between();
        // Reads the flag as well, so what a ring in between announced is visible to the caller.
        self.rung.swap(false, Ordering::AcqRel);
    }

    /// The descriptor that becomes readable when the wake is rung, for a poll with others.
    pub fn raw_fd(&self) -> Option<RawFd> {
        self.ends.as_ref().map(|ends| ends.wait.as_raw_fd())
    }
}

impl Default for LoopWake {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    // A ring from another thread ends a long wait at once; with no ring the wait lasts its time.
    // REQ: OA-REG-116
    #[test]
    fn a_ring_ends_a_wait_and_no_ring_leaves_it_its_time() {
        let wake = Arc::new(LoopWake::new());
        let began = Instant::now();
        assert!(!wake.wait(Duration::from_millis(60)));
        assert!(began.elapsed() >= Duration::from_millis(55));
        let ringer = Arc::clone(&wake);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            ringer.ring();
        });
        let began = Instant::now();
        assert!(wake.wait(Duration::from_secs(5)));
        assert!(began.elapsed() < Duration::from_secs(2));
        handle.join().expect("ringer");
    }

    // Many rings are one byte; a ring before the wait is not lost, and a wait that takes it leaves
    // the next ring able to be heard.
    // REQ: OA-REG-116
    #[test]
    fn rings_coalesce_and_a_ring_before_the_wait_is_kept() {
        let wake = LoopWake::new();
        for _ in 0..1000 {
            wake.ring();
        }
        assert!(wake.wait(Duration::from_secs(1)));
        assert!(!wake.wait(Duration::from_millis(5)), "one byte, taken");
        wake.ring();
        assert!(wake.wait(Duration::from_secs(1)));
    }

    // A ring that lands inside a take, between its two halves, does not leave the flag set with no
    // byte held, which would hide every later ring: the next ring is heard.
    // REQ: OA-REG-116
    #[test]
    fn a_ring_that_lands_inside_a_take_does_not_hide_the_next() {
        for rung_before in [false, true] {
            let wake = LoopWake::new();
            if rung_before {
                wake.ring();
            }
            wake.take_with(|| wake.ring());
            wake.ring();
            assert!(wake.wait(Duration::from_secs(1)), "{rung_before}");
        }
    }
}
