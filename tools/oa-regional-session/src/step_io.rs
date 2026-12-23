//! A stall hook for the file operations of a paced run (row w2-67). Shell.
//!
//! A test arms a stall for one named file operation under one directory; the first time that
//! operation runs there, [`stall_point`] sleeps for the time given, as a disk that does not answer
//! would, and keeps the thread it ran on. Nothing in the product arms one. The point costs one
//! relaxed load while none is armed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

/// A stall armed by a test. A7.2: cold struct.
struct Stall {
    scope: PathBuf,
    label: &'static str,
    time: Duration,
    /// Runs of the operation still to let past before the one that stalls.
    skip: u32,
    fired: Option<ThreadId>,
    /// When set the stall lasts until the test releases it (and `time` is the ceiling).
    hold: Option<Arc<Hold>>,
}

/// What a held stall waits on and what the test learns from it. A7.2: cold struct.
#[doc(hidden)]
pub struct Hold {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

/// The test's end of a held stall: it ends when the test says, not after a time.
#[doc(hidden)]
#[derive(Clone)]
pub struct Release(Arc<Hold>);

impl Release {
    /// Lets the held call go on.
    pub fn release(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.1 = true;
        self.0.changed.notify_all();
    }

    /// Whether the operation has reached the stall and is held.
    pub fn held(&self) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
    }
}

/// What a test runs at every file operation under a directory, given the operation's label.
#[doc(hidden)]
pub type CallHook = Arc<dyn Fn(&str) + Send + Sync>;

static ARMED: AtomicBool = AtomicBool::new(false);
static CALL_HOOKS: Mutex<Vec<(PathBuf, CallHook)>> = Mutex::new(Vec::new());
static STALLS: Mutex<Vec<Stall>> = Mutex::new(Vec::new());

/// Runs `hook` at every file operation under `scope` from now on, on the thread that makes the call
/// and before it is made: a disk that is slow at every call, or one a test lets go on call by call.
#[doc(hidden)]
pub fn set_call_hook(scope: &Path, hook: CallHook) {
    CALL_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((scope.to_path_buf(), hook));
    ARMED.store(true, Ordering::Release);
}

/// Arms one stall of `time` for the first run of the operation `label` under `scope`.
#[doc(hidden)]
pub fn arm_stall(scope: &Path, label: &'static str, time: Duration) {
    arm_stall_after(scope, label, 0, time);
}

/// As [`arm_stall`], after `skip` runs of the operation that do not stall.
#[doc(hidden)]
pub fn arm_stall_after(scope: &Path, label: &'static str, skip: u32, time: Duration) {
    let mut stalls = STALLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    stalls.push(Stall {
        scope: scope.to_path_buf(),
        label,
        time,
        skip,
        fired: None,
        hold: None,
    });
    ARMED.store(true, Ordering::Release);
}

/// As [`arm_stall_after`], for a stall that lasts until the test calls [`Release::release`] (a day
/// at the most), so that what the stalled call does after it returns is looked at when the test
/// says and not after a time that a loaded machine may overrun.
#[doc(hidden)]
pub fn arm_held_after(scope: &Path, label: &'static str, skip: u32) -> Release {
    let hold = Arc::new(Hold {
        state: Mutex::new((false, false)),
        changed: Condvar::new(),
    });
    let mut stalls = STALLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    stalls.push(Stall {
        scope: scope.to_path_buf(),
        label,
        time: Duration::from_secs(24 * 3600),
        skip,
        fired: None,
        hold: Some(Arc::clone(&hold)),
    });
    ARMED.store(true, Ordering::Release);
    Release(hold)
}

/// Removes the stall armed for `label` under `scope` and gives the thread it ran on; `None` when
/// the operation was not reached.
#[doc(hidden)]
pub fn take_stall(scope: &Path, label: &'static str) -> Option<ThreadId> {
    let mut stalls = STALLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = stalls
        .iter()
        .position(|s| s.scope == scope && s.label == label);
    at.map(|i| stalls.remove(i)).and_then(|s| s.fired)
}

/// The place a file operation named `label` on a file under `scope` calls first.
pub fn stall_point(scope: &Path, label: &str) {
    if !ARMED.load(Ordering::Acquire) {
        return;
    }
    let hook = CALL_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(under, _)| scope.starts_with(under))
        .map(|(_, hook)| Arc::clone(hook));
    if let Some(hook) = hook {
        hook(label);
    }
    let stall = {
        let mut stalls = STALLS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stalls
            .iter_mut()
            .find(|s| s.fired.is_none() && s.label == label && scope.starts_with(&s.scope))
            .and_then(|s| {
                if s.skip > 0 {
                    s.skip -= 1;
                    return None;
                }
                s.fired = Some(std::thread::current().id());
                Some((s.time, s.hold.clone()))
            })
    };
    match stall {
        Some((time, Some(hold))) => {
            let mut state = hold
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.0 = true;
            while !state.1 {
                let (next, timeout) = hold
                    .changed
                    .wait_timeout(state, time)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = next;
                if timeout.timed_out() {
                    break;
                }
            }
        }
        Some((time, None)) => std::thread::sleep(time),
        None => {}
    }
}
