//! Where the process's resident memory sits, by mapping, read from `/proc/self/smaps` with std
//! file I/O only (`--heap`). Shell (B1, B3, B7); Linux only, for the measurement, never an input
//! to a frame (RULESET B6).
//!
//! The workspace forbids `unsafe`, so a counting allocator and glibc's `mallinfo2` are out of
//! reach. The mappings still split the process into the main-arena heap (`[heap]`, grown by
//! `brk`), anonymous mappings (thread arenas and large allocations), the stack and file-backed
//! pages, which is the allocator-versus-structures split at page granularity.

/// One mapping's sizes, KiB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub name: String,
    pub size_kib: u64,
    pub rss_kib: u64,
    pub anonymous_kib: u64,
}

/// The kind of a mapping by its name column.
pub fn kind(name: &str) -> &'static str {
    match name {
        "[heap]" => "heap (brk)",
        "[stack]" => "stack",
        "" => "anonymous mmap",
        n if n.starts_with('[') => "kernel pages",
        _ => "file backed",
    }
}

/// Parses `smaps` text into its mappings. A header line starts a mapping; the `Size`, `Rss` and
/// `Anonymous` lines that follow fill it.
pub fn parse_smaps(text: &str) -> Vec<Mapping> {
    let mut out: Vec<Mapping> = Vec::new();
    for line in text.lines() {
        let first = line.split_whitespace().next().unwrap_or("");
        let is_header = first.contains('-')
            && first.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
            && !first.ends_with(':');
        if is_header {
            let name = line.split_whitespace().nth(5).unwrap_or("").to_string();
            out.push(Mapping {
                name,
                size_kib: 0,
                rss_kib: 0,
                anonymous_kib: 0,
            });
            continue;
        }
        let Some(current) = out.last_mut() else {
            continue;
        };
        let value = || -> u64 {
            line.split_whitespace()
                .nth(1)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0)
        };
        if line.starts_with("Size:") {
            current.size_kib = value();
        } else if line.starts_with("Rss:") {
            current.rss_kib = value();
        } else if line.starts_with("Anonymous:") {
            current.anonymous_kib = value();
        }
    }
    out
}

/// The process's mappings now; empty where `/proc` is unreadable.
pub fn read_mappings() -> Vec<Mapping> {
    // seal-allow: a /proc file of this process's mappings for the measurement; never an input
    std::fs::read_to_string("/proc/self/smaps")
        .map(|t| parse_smaps(&t))
        .unwrap_or_default()
}

/// A snapshot of the mappings with the process's `VmRSS` at the same moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub label: String,
    pub frame: u32,
    pub vm_rss_kib: u64,
    pub mappings: Vec<Mapping>,
}

/// Snapshots of the mappings at each new resident peak of a run.
#[derive(Default)]
pub struct HeapSampler {
    best: Option<Snapshot>,
    frames: u32,
}

/// Growth in `VmRSS` that earns a new snapshot, KiB (a snapshot reads every mapping).
const STEP_KIB: u64 = 512;

impl HeapSampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// After a frame: keeps a snapshot when the process is larger than the last one kept.
    pub fn sample(&mut self) {
        self.frames += 1;
        let rss = crate::scale_resident::status_kib("VmRSS");
        let floor = self.best.as_ref().map_or(0, |b| b.vm_rss_kib);
        if self.best.is_none() || rss >= floor.saturating_add(STEP_KIB) {
            self.best = Some(Snapshot {
                label: "peak".to_string(),
                frame: self.frames,
                vm_rss_kib: rss,
                mappings: read_mappings(),
            });
        }
    }

    /// The report: the peak snapshot and the end of the run.
    pub fn finish(self) -> String {
        let end = Snapshot {
            label: "end of run".to_string(),
            frame: self.frames,
            vm_rss_kib: crate::scale_resident::status_kib("VmRSS"),
            mappings: read_mappings(),
        };
        let mut out = String::from(
            "# resident memory by mapping kind, KiB (--heap; /proc/self/smaps)\npoint\tframe\tvm_rss\tkind\tmappings\trss\tanonymous\n",
        );
        for snap in self.best.iter().chain(std::iter::once(&end)) {
            out.push_str(&table(snap));
        }
        out.push_str(
            "# anonymous mappings of 1 MiB resident or more at the end: size_kib rss_kib\n",
        );
        for m in end
            .mappings
            .iter()
            .filter(|m| kind(&m.name) == "anonymous mmap" && m.rss_kib >= 1024)
        {
            out.push_str(&format!("anon\t{}\t{}\n", m.size_kib, m.rss_kib));
        }
        out
    }
}

fn table(snap: &Snapshot) -> String {
    let mut out = String::new();
    for k in [
        "heap (brk)",
        "anonymous mmap",
        "file backed",
        "stack",
        "kernel pages",
    ] {
        let rows: Vec<&Mapping> = snap
            .mappings
            .iter()
            .filter(|m| kind(&m.name) == k)
            .collect();
        out.push_str(&format!(
            "{}\t{}\t{}\t{k}\t{}\t{}\t{}\n",
            snap.label,
            snap.frame,
            snap.vm_rss_kib,
            rows.len(),
            rows.iter().map(|m| m.rss_kib).sum::<u64>(),
            rows.iter().map(|m| m.anonymous_kib).sum::<u64>(),
        ));
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
55d0-55e0 rw-p 00000000 00:00 0                                          [heap]
Size:                 64 kB
Rss:                  40 kB
Anonymous:            40 kB
7f00-7f10 rw-p 00000000 00:00 0
Size:                 16 kB
Rss:                   8 kB
Anonymous:             8 kB
7f20-7f30 r-xp 00000000 08:01 12 /usr/lib/libc.so.6
Size:                 16 kB
Rss:                  16 kB
Anonymous:             0 kB
";

    #[test]
    fn mappings_are_parsed_and_classed_by_their_name() {
        let m = parse_smaps(SAMPLE);
        assert_eq!(m.len(), 3);
        assert_eq!(
            (m[0].size_kib, m[0].rss_kib, m[0].anonymous_kib),
            (64, 40, 40)
        );
        assert_eq!(kind(&m[0].name), "heap (brk)");
        assert_eq!(kind(&m[1].name), "anonymous mmap");
        assert_eq!(kind(&m[2].name), "file backed");
        assert_eq!(m[2].rss_kib, 16);
    }

    #[test]
    fn a_report_lists_every_kind_for_the_end_of_the_run() {
        let mut sampler = HeapSampler::new();
        sampler.sample();
        let text = sampler.finish();
        assert!(text.contains("peak\t1\t"));
        assert!(text.contains("end of run\t1\t"));
        assert!(text.contains("\theap (brk)\t"));
    }
}
