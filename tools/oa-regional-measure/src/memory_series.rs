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
use crate::whole_nas_writer::{lock, RecordWriter};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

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
    dir: PathBuf,
    /// Written by the run's record writer (row w2-67).
    file: Arc<Mutex<File>>,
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
        Ok(Self {
            dir: dir.to_path_buf(),
            file: Arc::new(Mutex::new(file)),
            written: 0,
        })
    }

    /// Whether update `second` is one to sample.
    pub fn due(second: u32) -> bool {
        second % EVERY_UPDATES == 0
    }

    /// Samples written so far.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Hands the writer the sample of update `second`: the process, then each row.
    pub fn write(
        &mut self,
        second: u32,
        rows: &Rows,
        writer: &mut RecordWriter,
    ) -> Result<(), String> {
        let text = sample_text(second, rows);
        let (file, dir) = (Arc::clone(&self.file), self.dir.clone());
        writer.send(move || {
            oa_regional_session::step_io::stall_point(&dir, "series-write");
            lock(&file)
                .write_all(text.as_bytes())
                .map_err(|e| format!("write memory-series.tsv: {e}"))
        })?;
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

/// The value (the first number column) of one process line at each sample: `(second, value)`.
pub fn process_series(text: &str, name: &str) -> Vec<(u32, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let second: u32 = cols.next()?.parse().ok()?;
            (cols.next()? == "process" && cols.next()? == name).then_some(())?;
            Some((second, cols.next()?.parse().ok()?))
        })
        .collect()
}

/// A series' value at its first sample at or after `from_s` and at its last, or `None` when there
/// is no sample from `from_s` on.
pub fn growth_after(series: &[(u32, u64)], from_s: u32) -> Option<(u64, u64)> {
    let first = series.iter().find(|(second, _)| *second >= from_s)?;
    let last = series.last()?;
    Some((first.1, last.1))
}

/// One itemised structure's reserved bytes at the first sample at or after `from_s` and at the
/// last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowGrowth {
    pub holder: String,
    pub structure: String,
    pub first: u64,
    pub last: u64,
}

impl RowGrowth {
    /// Bytes the structure grew by (0 when it shrank).
    pub fn grew(&self) -> u64 {
        self.last.saturating_sub(self.first)
    }
}

/// Every itemised structure (not the process lines) with its reserved bytes at the first sample
/// at or after `from_s` and at the last sample, the largest growth first. A structure missing at
/// either sample is left out.
pub fn row_growth(text: &str, from_s: u32) -> Vec<RowGrowth> {
    let mut last_second = 0;
    let mut first_second = None;
    for line in text.lines().skip(1) {
        let Some(second) = line.split('\t').next().and_then(|c| c.parse::<u32>().ok()) else {
            continue;
        };
        last_second = last_second.max(second);
        if second >= from_s && first_second.is_none_or(|f| second < f) {
            first_second = Some(second);
        }
    }
    let Some(first_second) = first_second else {
        return Vec::new();
    };
    let read = |at: u32| -> std::collections::BTreeMap<(String, String), u64> {
        text.lines()
            .skip(1)
            .filter_map(|line| {
                let mut cols = line.split('\t');
                let second: u32 = cols.next()?.parse().ok()?;
                let holder = cols.next()?;
                let name = cols.next()?;
                let reserved: u64 = cols.next()?.parse().ok()?;
                (second == at && holder != "process")
                    .then(|| ((holder.to_string(), name.to_string()), reserved))
            })
            .collect()
    };
    let (first, last) = (read(first_second), read(last_second));
    let mut out: Vec<RowGrowth> = first
        .iter()
        .filter_map(|(key, &first)| {
            last.get(key).map(|&last| RowGrowth {
                holder: key.0.clone(),
                structure: key.1.clone(),
                first,
                last,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.grew()
            .cmp(&a.grew())
            .then_with(|| a.structure.cmp(&b.structure))
    });
    out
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
    fn the_series_is_read_by_name_and_judged_from_the_warmup() {
        let text = "second\tholder\tstructure\treserved_bytes\tused_bytes\tlen_bytes\n\
                    0\tprocess\tVmRSS KiB\t10\t10\t10\n\
                    1800\tprocess\tVmRSS KiB\t100\t100\t100\n\
                    3600\tprocess\tVmRSS KiB\t160\t160\t160\n\
                    3600\trun\tVmRSS KiB\t999\t0\t0\n";
        let series = process_series(text, "VmRSS KiB");
        assert_eq!(series, vec![(0, 10), (1800, 100), (3600, 160)]);
        assert_eq!(growth_after(&series, 1800), Some((100, 160)));
        assert_eq!(growth_after(&series, 1801), Some((160, 160)));
        assert_eq!(growth_after(&series, 3601), None);
    }

    #[test]
    fn the_rows_are_compared_between_the_first_sample_after_the_warmup_and_the_last() {
        let text = "second\tholder\tstructure\treserved_bytes\tused_bytes\tlen_bytes\n\
                    0\tprocess\tVmRSS KiB\t5\t5\t5\n\
                    0\trun\tlog\t1\t0\t0\n\
                    60\trun\tlog\t100\t0\t0\n\
                    60\trun\tupdates\t10\t0\t0\n\
                    120\trun\tlog\t100\t0\t0\n\
                    120\trun\tupdates\t40\t0\t0\n\
                    120\trun\tonly at the end\t7\t0\t0\n\
                    120\tprocess\tVmRSS KiB\t9\t9\t9\n";
        let rows = row_growth(text, 60);
        let grew: Vec<(&str, u64)> = rows
            .iter()
            .map(|r| (r.structure.as_str(), r.grew()))
            .collect();
        assert_eq!(grew, vec![("updates", 30), ("log", 0)]);
        assert_eq!((rows[0].first, rows[0].last), (10, 40));
        assert!(row_growth(text, 121).is_empty());
    }

    #[test]
    fn a_sample_is_due_every_sixty_updates_from_the_first() {
        assert!(Series::due(0));
        assert!(!Series::due(59));
        assert!(Series::due(60));
        assert!(Series::due(3_600));
    }
}
