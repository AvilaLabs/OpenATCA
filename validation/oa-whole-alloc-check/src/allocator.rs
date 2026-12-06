#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
//! Test-only allocator observer. Shell (B3): system allocation, counters and a table of call
//! sites. While armed it counts every `alloc`, `alloc_zeroed`, `realloc` and `dealloc`, and for
//! each allocating call it takes the stack with glibc's `backtrace` (no allocation after the
//! first call, which the control makes before arming) and counts it under the hash of the
//! return addresses. The table is fixed, atomics only; the hook never allocates, locks or
//! re-enters. Single-threaded use: a second thread allocating inside the dynamic loader's lock
//! while this one unwinds could deadlock, and the run is one thread.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Return addresses kept per site.
pub const DEPTH: usize = 40;
/// Sites kept; a call from one past the table is counted in `LOST_SITES` only.
pub const SITES: usize = 8192;

extern "C" {
    fn backtrace(buffer: *mut *mut c_void, size: c_int) -> c_int;
}

struct Site {
    hash: AtomicU64,
    calls: AtomicU64,
    bytes: AtomicU64,
    depth: AtomicUsize,
    frames: [AtomicUsize; DEPTH],
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_SITE: Site = Site {
    hash: AtomicU64::new(0),
    calls: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
    depth: AtomicUsize::new(0),
    frames: [const { AtomicUsize::new(0) }; DEPTH],
};

static ARMED: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static REALLOCS: AtomicU64 = AtomicU64::new(0);
static FREES: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static LOST_SITES: AtomicU64 = AtomicU64::new(0);
static TABLE: [Site; SITES] = [EMPTY_SITE; SITES];

struct CountingSystem;

fn record(size: usize, realloc: bool) {
    if !ARMED.load(Ordering::Relaxed) {
        return;
    }
    // Disarmed while unwinding, so nothing the unwinder does is counted or recursed into.
    ARMED.store(false, Ordering::Relaxed);
    let counter = if realloc { &REALLOCS } else { &ALLOCS };
    counter.fetch_add(1, Ordering::Relaxed);
    BYTES.fetch_add(size as u64, Ordering::Relaxed);
    let mut stack = [std::ptr::null_mut::<c_void>(); DEPTH];
    // SAFETY: `stack` holds `DEPTH` pointers and `DEPTH` is the size passed.
    let found = unsafe { backtrace(stack.as_mut_ptr(), DEPTH as c_int) };
    let found_frames = usize::try_from(found).unwrap_or(0).min(DEPTH);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for address in stack.iter().take(found_frames) {
        hash = (hash ^ (*address as usize as u64)).wrapping_mul(0x0100_0000_01b3);
    }
    hash |= 1;
    let mut index = (hash as usize) % SITES;
    for _ in 0..SITES {
        let Some(site) = TABLE.get(index) else {
            break;
        };
        let mut found = site.hash.load(Ordering::Relaxed) == hash;
        if !found && site.hash.load(Ordering::Relaxed) == 0 {
            match site
                .hash
                .compare_exchange(0, hash, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => {
                    for (cell, address) in site.frames.iter().zip(stack.iter()).take(found_frames) {
                        cell.store(*address as usize, Ordering::Relaxed);
                    }
                    site.depth.store(found_frames, Ordering::Relaxed);
                    found = true;
                }
                Err(other) => found = other == hash,
            }
        }
        if found {
            site.calls.fetch_add(1, Ordering::Relaxed);
            site.bytes.fetch_add(size as u64, Ordering::Relaxed);
            ARMED.store(true, Ordering::Relaxed);
            return;
        }
        index = (index + 1) % SITES;
    }
    LOST_SITES.fetch_add(1, Ordering::Relaxed);
    ARMED.store(true, Ordering::Relaxed);
}

// SAFETY: each allocation operation is forwarded to System with the caller's unchanged layout,
// pointer and size; dealloc forwards the matching pair unchanged. The hook uses only atomics and
// the stack walk before forwarding and does not allocate, lock, access TLS, or re-enter.
unsafe impl GlobalAlloc for CountingSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size(), false);
        // SAFETY: `layout` is passed unchanged from the caller to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size(), false);
        // SAFETY: `layout` is passed unchanged from the caller to the system allocator.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size, true);
        // SAFETY: `ptr` and `layout` are the original allocation pair supplied to this call.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.load(Ordering::Relaxed) {
            FREES.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `ptr` and `layout` are forwarded unchanged from the allocator caller.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingSystem = CountingSystem;

/// One call site: the stack of return addresses of its allocating calls, innermost first.
pub struct SiteCount {
    pub calls: u64,
    pub bytes: u64,
    pub frames: Vec<usize>,
}

/// What one armed window saw.
pub struct Window {
    pub allocs: u64,
    pub reallocs: u64,
    pub frees: u64,
    pub bytes: u64,
    pub lost_sites: u64,
    pub sites: Vec<SiteCount>,
}

/// Makes the first `backtrace` call, which loads the unwinder and allocates, so no armed call
/// does; clears every counter and the site table.
pub fn reset() {
    let mut warm = [std::ptr::null_mut::<c_void>(); 4];
    // SAFETY: `warm` holds four pointers and four is the size passed.
    let _ = unsafe { backtrace(warm.as_mut_ptr(), 4) };
    for site in &TABLE {
        site.hash.store(0, Ordering::SeqCst);
        site.calls.store(0, Ordering::SeqCst);
        site.bytes.store(0, Ordering::SeqCst);
        site.depth.store(0, Ordering::SeqCst);
    }
    for counter in [&ALLOCS, &REALLOCS, &FREES, &BYTES, &LOST_SITES] {
        counter.store(0, Ordering::SeqCst);
    }
}

/// Starts counting; the counters keep what earlier windows added.
pub fn arm() {
    ARMED.store(true, Ordering::SeqCst);
}

/// Stops counting.
pub fn disarm() {
    ARMED.store(false, Ordering::SeqCst);
}

/// Allocating calls (including reallocations) and frees counted so far.
pub fn counts() -> (u64, u64) {
    (
        ALLOCS.load(Ordering::Relaxed) + REALLOCS.load(Ordering::Relaxed),
        FREES.load(Ordering::Relaxed),
    )
}

/// Reads the counters and the site table; call it disarmed.
pub fn read() -> Window {
    let mut sites = Vec::new();
    for site in &TABLE {
        if site.hash.load(Ordering::SeqCst) == 0 {
            continue;
        }
        let depth = site.depth.load(Ordering::SeqCst).min(DEPTH);
        sites.push(SiteCount {
            calls: site.calls.load(Ordering::SeqCst),
            bytes: site.bytes.load(Ordering::SeqCst),
            frames: site
                .frames
                .iter()
                .take(depth)
                .map(|cell| cell.load(Ordering::SeqCst))
                .collect(),
        });
    }
    Window {
        allocs: ALLOCS.load(Ordering::SeqCst),
        reallocs: REALLOCS.load(Ordering::SeqCst),
        frees: FREES.load(Ordering::SeqCst),
        bytes: BYTES.load(Ordering::SeqCst),
        lost_sites: LOST_SITES.load(Ordering::SeqCst),
        sites,
    }
}
