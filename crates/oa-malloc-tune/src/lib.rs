#![deny(unsafe_code)]
//! The allocator setting of the session programs (OA-REG-064). Shell: it asks the C library to
//! keep its large-block threshold where it is.

// The one module that holds `unsafe` (RULESET A0); its header says what bounds it.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
mod glibc;

/// The size from which a block is mapped on its own and given back whole when freed.
pub const LARGE_BLOCK_BYTES: i32 = 131_072;

/// The free space at the top of the heap that is kept, not given back and faulted in again.
pub const HEAP_TOP_KEEP_BYTES: i32 = 4 << 20;

/// Fixes the large-block threshold at [`LARGE_BLOCK_BYTES`] and switches off glibc's dynamic raising
/// of it, so a large block that is freed leaves nothing behind in the heap. Call it before the
/// program allocates anything of size. Returns whether the setting took; on a failure, one line
/// goes to standard error. On a target that is not Linux with glibc it does nothing and returns
/// `true`.
pub fn fix_large_block_threshold() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let set = glibc::set_mmap_threshold(LARGE_BLOCK_BYTES)
            & glibc::set_trim_threshold(HEAP_TOP_KEEP_BYTES);
        if !set {
            eprintln!(
                "oa-malloc-tune: mallopt refused; large blocks keep glibc's dynamic threshold"
            );
        }
        set
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        true
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    // REQ: OA-REG-064
    #[test]
    fn a_freed_large_block_does_not_raise_the_threshold_once_it_is_fixed() {
        assert!(fix_large_block_threshold());
        // Freeing a 4 MiB block would, under the dynamic threshold, move the threshold to 4 MiB
        // and put the next 300 KB block in the heap; fixed, it is mapped on its own, which glibc
        // places 16 bytes past a page boundary.
        drop(std::hint::black_box(Vec::<u8>::with_capacity(4 << 20)));
        let block = std::hint::black_box(Vec::<u8>::with_capacity(300_000));
        assert_eq!(block.as_ptr() as usize % 4096, 16);
    }
}
