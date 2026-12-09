#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
//! Test-only allocator observer for the memory check (row w2-66). Shell (B3): the system
//! allocator with atomic counters. Every allocation adds to the live bytes, every free takes
//! from them, and the peak of the live bytes is kept. An allocation of [`BIG`] bytes or more is
//! also remembered with the return addresses of its stack until it is freed, so the largest
//! buffers alive at any moment are named by call site. The table is fixed, atomics only; the
//! hook never allocates, locks or re-enters. Single-threaded use: a second thread allocating
//! while the first walks its stack skips the stack (the bytes are still counted).
use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Allocations of this many bytes or more are remembered with their stack.
pub const BIG: usize = 64 * 1024;
/// Return addresses kept per allocation.
pub const DEPTH: usize = 12;
/// Big allocations alive at once that the table can hold.
const SLOTS: usize = 16_384;
/// A slot whose allocation has been freed.
const FREED: usize = usize::MAX;

extern "C" {
    fn backtrace(buffer: *mut *mut c_void, size: c_int) -> c_int;
}

struct Slot {
    ptr: AtomicUsize,
    size: AtomicUsize,
    frames: [AtomicUsize; DEPTH],
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY: Slot = Slot {
    ptr: AtomicUsize::new(0),
    size: AtomicUsize::new(0),
    frames: [const { AtomicUsize::new(0) }; DEPTH],
};

static TABLE: [Slot; SLOTS] = [EMPTY; SLOTS];
static BUSY: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static FREES: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);

struct Counting;

fn slot_for(ptr: usize, step: usize) -> usize {
    (ptr >> 4).wrapping_add(step) % SLOTS
}

fn remember(ptr: *mut u8, size: usize) {
    if BUSY.swap(true, Ordering::Acquire) {
        LOST.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut stack = [std::ptr::null_mut::<c_void>(); DEPTH];
    // SAFETY: `stack` holds `DEPTH` pointers and `DEPTH` is the size passed.
    let found = unsafe { backtrace(stack.as_mut_ptr(), DEPTH as c_int) };
    let found = usize::try_from(found).unwrap_or(0).min(DEPTH);
    let address = ptr as usize;
    for step in 0..SLOTS {
        let Some(slot) = TABLE.get(slot_for(address, step)) else {
            break;
        };
        let held = slot.ptr.load(Ordering::Relaxed);
        if held == 0 || held == FREED {
            slot.size.store(size, Ordering::Relaxed);
            for (cell, frame) in slot.frames.iter().zip(stack.iter()).take(found) {
                cell.store(*frame as usize, Ordering::Relaxed);
            }
            for cell in slot.frames.iter().skip(found) {
                cell.store(0, Ordering::Relaxed);
            }
            slot.ptr.store(address, Ordering::Release);
            BUSY.store(false, Ordering::Release);
            return;
        }
    }
    LOST.fetch_add(1, Ordering::Relaxed);
    BUSY.store(false, Ordering::Release);
}

fn forget(ptr: *mut u8) {
    let address = ptr as usize;
    for step in 0..SLOTS {
        let Some(slot) = TABLE.get(slot_for(address, step)) else {
            return;
        };
        match slot.ptr.load(Ordering::Acquire) {
            0 => return,
            held if held == address => {
                slot.ptr.store(FREED, Ordering::Release);
                return;
            }
            _ => {}
        }
    }
}

fn on_alloc(ptr: *mut u8, size: usize) {
    if ptr.is_null() {
        return;
    }
    ALLOCS.fetch_add(1, Ordering::Relaxed);
    let live = LIVE.fetch_add(size as u64, Ordering::Relaxed) + size as u64;
    PEAK.fetch_max(live, Ordering::Relaxed);
    if size >= BIG {
        remember(ptr, size);
    }
}

fn on_free(ptr: *mut u8, size: usize) {
    FREES.fetch_add(1, Ordering::Relaxed);
    LIVE.fetch_sub(size as u64, Ordering::Relaxed);
    if size >= BIG {
        forget(ptr);
    }
}

// SAFETY: each allocation operation is forwarded to System with the caller's unchanged layout,
// pointer and size. The hook uses only atomics and, for a big allocation, one stack walk before
// returning; it does not allocate, lock, access TLS, or re-enter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` is passed unchanged from the caller to the system allocator.
        let ptr = unsafe { System.alloc(layout) };
        on_alloc(ptr, layout.size());
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: `layout` is passed unchanged from the caller to the system allocator.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        on_alloc(ptr, layout.size());
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` and `layout` are the original allocation pair supplied to this call.
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        if !moved.is_null() {
            on_free(ptr, layout.size());
            on_alloc(moved, new_size);
        }
        moved
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        on_free(ptr, layout.size());
        // SAFETY: `ptr` and `layout` are forwarded unchanged from the allocator caller.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Calls the stack walker once, so its first-use allocation is made before any counting reads.
pub fn warm() {
    let mut stack = [std::ptr::null_mut::<c_void>(); DEPTH];
    // SAFETY: `stack` holds `DEPTH` pointers and `DEPTH` is the size passed.
    let _ = unsafe { backtrace(stack.as_mut_ptr(), DEPTH as c_int) };
}

/// Live bytes, the peak of the live bytes, allocations and frees, in that order.
pub fn numbers() -> [u64; 4] {
    [
        LIVE.load(Ordering::Relaxed),
        PEAK.load(Ordering::Relaxed),
        ALLOCS.load(Ordering::Relaxed),
        FREES.load(Ordering::Relaxed),
    ]
}

/// Big allocations that could not be remembered (table full or two threads at once).
pub fn lost() -> u64 {
    LOST.load(Ordering::Relaxed)
}

/// One big allocation alive now.
pub struct BigLive {
    pub size: usize,
    pub frames: Vec<usize>,
}

/// Every big allocation alive now, with its stack.
pub fn big_live() -> Vec<BigLive> {
    let mut out = Vec::new();
    for slot in &TABLE {
        let ptr = slot.ptr.load(Ordering::Acquire);
        if ptr == 0 || ptr == FREED {
            continue;
        }
        out.push(BigLive {
            size: slot.size.load(Ordering::Relaxed),
            frames: slot
                .frames
                .iter()
                .map(|cell| cell.load(Ordering::Relaxed))
                .take_while(|frame| *frame != 0)
                .collect(),
        });
    }
    out
}
