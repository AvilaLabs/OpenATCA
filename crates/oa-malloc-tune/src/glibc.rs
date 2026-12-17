//! `mallopt` of glibc. This is the one unsafe code of the crate: a call into the C library with
//! two integers, bounded below.

use core::ffi::c_int;

/// `M_MMAP_THRESHOLD` of `<malloc.h>`. Setting it also turns off glibc's dynamic threshold.
const M_MMAP_THRESHOLD: c_int = -3;
/// `M_TRIM_THRESHOLD` of `<malloc.h>`: the free space at the top of the heap above which glibc
/// gives it back to the system.
const M_TRIM_THRESHOLD: c_int = -1;

extern "C" {
    fn mallopt(param: c_int, value: c_int) -> c_int;
}

/// Sets the size from which glibc maps a block on its own, to `bytes`. True when glibc took it.
pub(crate) fn set_mmap_threshold(bytes: i32) -> bool {
    set(M_MMAP_THRESHOLD, bytes)
}

/// Sets the free space at the top of the heap that glibc keeps before it trims, to `bytes`. True
/// when glibc took it.
pub(crate) fn set_trim_threshold(bytes: i32) -> bool {
    set(M_TRIM_THRESHOLD, bytes)
}

fn set(param: c_int, value: i32) -> bool {
    // SAFETY: `mallopt` takes two integers by value and no pointer, reads and writes only glibc's
    // own parameters under its arena lock, and returns 1 on success and 0 on a refusal. The
    // program has not yet started other threads when the session programs call it, and the call
    // is sound with them too.
    unsafe { mallopt(param, value) == 1 }
}
