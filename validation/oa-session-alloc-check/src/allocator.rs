#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
//! Test-only allocator observer. Shell (B3): system allocation and counters. Counts every
//! `alloc`, `alloc_zeroed` and `realloc` while armed, with the requested bytes, and keeps the size
//! of each in a fixed table so a cold report can say which structures they were. Never allocates.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Sizes kept per window; calls past it are counted but their size is only in `bytes`.
pub const LOG_SLOTS: usize = 1 << 16;

static ARMED: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static LOGGED: AtomicUsize = AtomicUsize::new(0);
static LOG: [AtomicUsize; LOG_SLOTS] = [const { AtomicUsize::new(0) }; LOG_SLOTS];

struct CountingSystem;

fn record(size: usize) {
    if ARMED.load(Ordering::Relaxed) {
        CALLS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(size as u64, Ordering::Relaxed);
        let slot = LOGGED.fetch_add(1, Ordering::Relaxed);
        if let Some(cell) = LOG.get(slot) {
            cell.store(size, Ordering::Relaxed);
        }
    }
}

// SAFETY: each allocation operation is forwarded to System with the caller's unchanged layout,
// pointer and size; dealloc forwards the matching pair unchanged. The hook uses only atomics
// before forwarding and does not allocate, lock, access TLS, or re-enter.
unsafe impl GlobalAlloc for CountingSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: `layout` is passed unchanged from the caller to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: `layout` is passed unchanged from the caller to the system allocator.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        // SAFETY: `ptr` and `layout` are the original allocation pair supplied to this call.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` and `layout` are forwarded unchanged from the allocator caller.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingSystem = CountingSystem;

/// What one armed window saw.
pub struct Window {
    pub calls: u64,
    pub bytes: u64,
    /// The size of each counted call, in call order (up to [`LOG_SLOTS`]).
    pub sizes: Vec<usize>,
}

/// Clears and arms the counters.
pub fn start() {
    CALLS.store(0, Ordering::SeqCst);
    BYTES.store(0, Ordering::SeqCst);
    LOGGED.store(0, Ordering::SeqCst);
    ARMED.store(true, Ordering::SeqCst);
}

/// Disarms and reads the counters. The size list is built after disarming.
pub fn stop() -> Window {
    ARMED.store(false, Ordering::SeqCst);
    let calls = CALLS.load(Ordering::SeqCst);
    let kept = LOGGED.load(Ordering::SeqCst).min(LOG_SLOTS);
    Window {
        calls,
        bytes: BYTES.load(Ordering::SeqCst),
        sizes: LOG
            .iter()
            .take(kept)
            .map(|cell| cell.load(Ordering::Relaxed))
            .collect(),
    }
}
