//! A stall hook for the file operations of a paced run (row w2-67). Shell.
//!
//! A test arms a stall for one named file operation under one directory; the first time that
//! operation runs there, [`stall_point`] sleeps for the time given, as a disk that does not answer
//! would, and keeps the thread it ran on. Nothing in the product arms one. The point costs one
//! relaxed load while none is armed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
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
}

static ARMED: AtomicBool = AtomicBool::new(false);
static STALLS: Mutex<Vec<Stall>> = Mutex::new(Vec::new());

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
    });
    ARMED.store(true, Ordering::Release);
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
    let time = {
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
                Some(s.time)
            })
    };
    if let Some(time) = time {
        std::thread::sleep(time);
    }
}
