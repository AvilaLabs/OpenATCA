//! A call on a file that may never return, bounded (OA-REG-116, the close of a session). Shell.
//!
//! A thread cannot be killed, and a write or a sync on a disk that does not answer does not
//! return. The close of a session makes such calls, so each runs on a thread of its own and the
//! closing thread waits for its result until a deadline shared by every call of the close. A call
//! that has not returned by then is left behind: its thread is detached and ends when the call
//! returns, or with the process. Nothing is joined that may not return, and a call is not started
//! once the deadline has passed.

use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::Instant;

/// Why a bounded call has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallEnd {
    /// The call had not returned at the deadline (or the deadline had passed before it began).
    Unanswered,
    /// The thread ended without a result: it panicked, or none could be started.
    Died,
}

/// A call running on its own thread.
// A7.2: cold struct, size guard waived; at most a few per close.
pub(crate) struct Call<T> {
    result: Option<Receiver<T>>,
}

impl<T: Send + 'static> Call<T> {
    /// Starts `work` on a thread of its own named `name`. `None` when `deadline` has passed: no
    /// thread is started for a call that could not be waited for.
    pub(crate) fn start(
        deadline: Instant,
        name: &str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Self {
        if Instant::now() >= deadline {
            return Self { result: None };
        }
        let (send, receive) = sync_channel(1);
        let started = std::thread::Builder::new()
            .name(format!("close-{name}"))
            .spawn(move || {
                // The receiver may be gone when the call returns late: the result is dropped.
                let _ = send.send(work());
            });
        match started {
            Ok(_) => Self {
                result: Some(receive),
            },
            Err(_) => Self { result: None },
        }
    }

    /// Waits for the result until `deadline`.
    pub(crate) fn wait_until(self, deadline: Instant) -> Result<T, CallEnd> {
        let Some(receive) = self.result else {
            return Err(if Instant::now() >= deadline {
                CallEnd::Unanswered
            } else {
                CallEnd::Died
            });
        };
        let left = deadline.saturating_duration_since(Instant::now());
        match receive.recv_timeout(left) {
            Ok(value) => Ok(value),
            Err(RecvTimeoutError::Timeout) => Err(CallEnd::Unanswered),
            Err(RecvTimeoutError::Disconnected) => Err(CallEnd::Died),
        }
    }
}

/// Runs `work` on a thread of its own and waits for it until `deadline`.
pub(crate) fn call_until<T: Send + 'static>(
    deadline: Instant,
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, CallEnd> {
    Call::start(deadline, name, work).wait_until(deadline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // REQ: OA-REG-116
    #[test]
    fn a_call_that_never_returns_ends_at_the_deadline_and_a_late_one_is_left_behind() {
        let began = Instant::now();
        let hung = call_until(began + Duration::from_millis(200), "hung", || {
            std::thread::sleep(Duration::from_secs(3600));
        });
        assert_eq!(hung, Err(CallEnd::Unanswered));
        assert!(began.elapsed() < Duration::from_secs(2));
        assert_eq!(
            call_until(Instant::now() + Duration::from_secs(5), "fast", || 7),
            Ok(7)
        );
    }

    // REQ: OA-REG-116
    #[test]
    fn no_thread_is_started_past_the_deadline_and_a_panic_is_not_a_result() {
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&ran);
        let past = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        let refused = call_until(past, "late", move || {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert_eq!(refused, Err(CallEnd::Unanswered));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
        let died: Result<(), CallEnd> =
            call_until(Instant::now() + Duration::from_secs(5), "dies", || {
                unreachable!("a worker that dies");
            });
        assert_eq!(died, Err(CallEnd::Died));
    }
}
