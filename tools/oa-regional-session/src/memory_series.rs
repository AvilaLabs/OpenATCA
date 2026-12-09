//! The memory of a long run, sampled once a minute (row w2-66). Shell (B1, B3).
//!
//! `memory-series.tsv` in the run's record folder gets, at every sample, one line for the
//! process (`VmRSS`, `VmHWM`, and the live heap when a counting allocator is linked and has
//! registered itself with [`set_heap_probe`]) and one line for every structure the session
//! itemises: the runtime's own tables and the run's logs, recorders and per-update records.
//! The file is appended to as the run goes and is never read back, so the sampler itself holds
//! nothing that grows with the run.

use crate::scale_memory::Rows;
use crate::scale_resident::status_kib;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;

/// Updates between two samples: one a minute at one update a second.
pub const EVERY_UPDATES: u32 = 60;
/// The header of `memory-series.tsv`.
pub const HEADER: &str = "second\tholder\tstructure\treserved_bytes\tused_bytes\tlen_bytes\n";

/// The numbers a counting allocator gives: live bytes, peak live bytes, allocations, frees.
pub type HeapNumbers = [u64; 4];

static HEAP_PROBE: OnceLock<fn() -> HeapNumbers> = OnceLock::new();
static SAMPLE_HOOK: OnceLock<fn(u32)> = OnceLock::new();

/// Registers the counting allocator's reader. The product binary never calls this; a validation
/// tool that links an allocator does, before the run.
pub fn set_heap_probe(probe: fn() -> HeapNumbers) {
    // A second registration keeps the first: the allocator is one per process.
    let _ = HEAP_PROBE.set(probe);
}

/// Registers a function called with the update number after every sample is written, so a
/// validation tool can keep its own view of the run (for example the big buffers alive now) as of
/// the last sample. The product binary never calls this.
pub fn set_sample_hook(hook: fn(u32)) {
    let _ = SAMPLE_HOOK.set(hook);
}

/// The writer of `memory-series.tsv`. A7.2: cold struct.
pub struct Series {
    file: File,
    written: u32,
}

impl Series {
    /// Creates `memory-series.tsv` in `dir`, which exists. A file that exists is refused.
    pub fn create(dir: &Path) -> Result<Self, String> {
        let path = dir.join("memory-series.tsv");
        oa_sealed::refuse(&path)?;
        // seal-allow: create-new run record after path refusal; write only, never reads an input
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("create {}: {e}", path.display()))?;
        file.write_all(HEADER.as_bytes())
            .map_err(|e| format!("write {}: {e}", path.display()))?;
        Ok(Self { file, written: 0 })
    }

    /// Whether update `second` is one to sample.
    pub fn due(second: u32) -> bool {
        second % EVERY_UPDATES == 0
    }

    /// Samples written so far.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Appends the sample of update `second`: the process, then each row.
    pub fn write(&mut self, second: u32, rows: &Rows) -> Result<(), String> {
        let text = sample_text(second, rows);
        self.file
            .write_all(text.as_bytes())
            .map_err(|e| format!("write memory-series.tsv: {e}"))?;
        self.written = self.written.saturating_add(1);
        if let Some(hook) = SAMPLE_HOOK.get() {
            hook(second);
        }
        Ok(())
    }
}

/// The text of one sample.
pub fn sample_text(second: u32, rows: &Rows) -> String {
    let mut text = String::new();
    let rss = status_kib("VmRSS");
    let hwm = status_kib("VmHWM").max(rss);
    text.push_str(&format!(
        "{second}\tprocess\tVmRSS KiB\t{rss}\t{rss}\t{rss}\n{second}\tprocess\tVmHWM KiB\t{hwm}\t{hwm}\t{hwm}\n"
    ));
    if let Some(probe) = HEAP_PROBE.get() {
        let [live, peak, allocs, frees] = probe();
        for (name, value) in [
            ("heap live bytes", live),
            ("heap peak bytes", peak),
            ("heap allocations", allocs),
            ("heap frees", frees),
        ] {
            text.push_str(&format!(
                "{second}\tprocess\t{name}\t{value}\t{value}\t{value}\n"
            ));
        }
    }
    for row in rows.rows() {
        text.push_str(&format!(
            "{second}\t{}\t{}\t{}\t{}\t{}\n",
            row.holder, row.name, row.reserved_bytes, row.used_bytes, row.len_bytes
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn a_sample_names_the_process_and_every_row() {
        let mut rows = Rows::default();
        let held: Vec<u64> = Vec::with_capacity(16);
        rows.vec("run", "a vector", &held);
        let text = sample_text(120, &rows);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("120\tprocess\tVmRSS KiB\t"));
        assert!(lines[1].starts_with("120\tprocess\tVmHWM KiB\t"));
        let last = lines[lines.len() - 1];
        assert_eq!(last, "120\trun\ta vector\t128\t0\t0");
    }

    #[test]
    fn a_sample_is_due_every_sixty_updates_from_the_first() {
        assert!(Series::due(0));
        assert!(!Series::due(59));
        assert!(Series::due(60));
        assert!(Series::due(3_600));
    }
}
