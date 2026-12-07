//! Resident memory of the scale tool's own process, read from `/proc` with std file I/O only.
//! Shell (B1, B3, B7); Linux only, for the measurement and never an input to a frame.
//!
//! `/proc/self/pagemap` has one 64-bit entry per virtual page: bit 63 is set when the page is in
//! memory, bit 62 when it is swapped out. Both bits can be read without privilege (the frame number
//! bits read as zero). A buffer's resident bytes are the pages its byte range touches that are
//! present or swapped, times the page size, so a buffer under one page, or two buffers on one page,
//! each count the whole page.

use std::fs::File;
use std::os::unix::fs::FileExt;

/// The page size the pagemap indexes by (every Linux target this tool is built for uses 4 KiB).
pub const PAGE_BYTES: usize = 4096;

const PRESENT: u64 = 1 << 63;
const SWAPPED: u64 = 1 << 62;
/// Entries read in one call.
const CHUNK_PAGES: usize = 512;
/// The longest range read: 64 GiB of 4 KiB pages.
const MAX_PAGES: usize = 1 << 24;

/// Whether one pagemap entry has the page in memory (bit 63) or swapped out (bit 62).
pub fn entry_is_resident(entry: u64) -> bool {
    entry & PRESENT != 0 || entry & SWAPPED != 0
}

/// The open pagemap of this process; reads as zero where it cannot be opened.
pub struct Pagemap(Option<File>);

impl Default for Pagemap {
    fn default() -> Self {
        // seal-allow: a /proc file of this process's page table for the measurement; never an input
        Self(File::open("/proc/self/pagemap").ok())
    }
}

impl Pagemap {
    /// Bytes of `[start, start + len)` on pages that are present or swapped, page granular. Zero
    /// for an empty range or an unreadable pagemap.
    pub fn resident_bytes(&self, start: usize, len: usize) -> u64 {
        self.resident_bytes_capped(start, len, MAX_PAGES)
    }

    /// [`Pagemap::resident_bytes`] refusing, with zero, a range of more than `max_pages` pages.
    pub fn resident_bytes_capped(&self, start: usize, len: usize, max_pages: usize) -> u64 {
        let Some(file) = &self.0 else {
            return 0;
        };
        if len == 0 {
            return 0;
        }
        let Some(end) = start.checked_add(len) else {
            return 0;
        };
        let first = start / PAGE_BYTES;
        let last = (end - 1) / PAGE_BYTES;
        let Some(total) = (last + 1).checked_sub(first) else {
            return 0;
        };
        // A range this long is not a buffer of this program; refuse it rather than read the
        // pagemap for hours.
        if total > max_pages {
            return 0;
        }
        let mut buf = vec![0u8; CHUNK_PAGES * 8];
        let mut pages = 0u64;
        for chunk in 0..total.div_ceil(CHUNK_PAGES) {
            let done = chunk * CHUNK_PAGES;
            let n = (total - done).min(CHUNK_PAGES);
            let Some(window) = buf.get_mut(..n * 8) else {
                return 0;
            };
            if file
                .read_exact_at(window, ((first + done) as u64) * 8)
                .is_err()
            {
                return 0;
            }
            for entry in window.chunks_exact(8) {
                let Ok(raw) = <[u8; 8]>::try_from(entry) else {
                    return 0;
                };
                if entry_is_resident(u64::from_le_bytes(raw)) {
                    pages += 1;
                }
            }
        }
        pages * PAGE_BYTES as u64
    }
}

/// The text of one file of `/proc/self` (`status`, `smaps`), `None` where it is unreadable. A shared
/// helper for the measurement reads, with its one `seal-allow`; it is not a guard.
pub fn proc_self_text(name: &str) -> Option<String> {
    // seal-allow: a /proc file of this process's memory for the measurement; never an input
    std::fs::read_to_string(format!("/proc/self/{name}")).ok()
}

/// A `kB` field of `/proc/self/status` (`VmRSS`, `VmHWM`, `RssAnon`, `RssFile`), 0 where unreadable.
pub fn status_kib(field: &str) -> u64 {
    let Some(text) = proc_self_text("status") else {
        return 0;
    };
    let key = format!("{field}:");
    text.lines()
        .find_map(|line| line.strip_prefix(key.as_str()))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}
