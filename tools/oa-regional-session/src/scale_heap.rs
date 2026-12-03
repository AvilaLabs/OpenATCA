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
    /// First and one past the last byte address of the mapping.
    pub start: usize,
    pub end: usize,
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
            let range = first.split_once('-').unwrap_or(("", ""));
            let hex = |t: &str| usize::from_str_radix(t, 16).unwrap_or(0);
            out.push(Mapping {
                name,
                start: hex(range.0),
                end: hex(range.1),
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

/// A named buffer the process holds: where it starts, the bytes it reserves, and how many of
/// those bytes are resident (page granular, from the pagemap, taken when the span was listed).
/// For a hash map the bytes are an estimate (capacity times entry size).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub name: String,
    pub addr: usize,
    pub bytes: u64,
    pub resident: u64,
}

/// What the named buffers cover of one mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    /// Buffer name, summed over every buffer of that name inside the mapping.
    pub name: String,
    pub buffers: usize,
    pub bytes: u64,
    pub resident: u64,
}

/// The named buffers inside `[start, end)`, grouped by name, largest resident first. A buffer
/// that straddles the edge counts the part inside, its resident bytes in proportion.
pub fn cover(start: usize, end: usize, spans: &[Span]) -> Vec<Cover> {
    let mut out: Vec<Cover> = Vec::new();
    for s in spans {
        let s_end = s
            .addr
            .saturating_add(usize::try_from(s.bytes).unwrap_or(usize::MAX));
        let lo = s.addr.max(start);
        let hi = s_end.min(end);
        if s.bytes == 0 || lo >= hi {
            continue;
        }
        let inside = (hi - lo) as u64;
        let resident =
            u64::try_from(u128::from(s.resident) * u128::from(inside) / u128::from(s.bytes))
                .unwrap_or(0);
        match out.iter_mut().find(|c| c.name == s.name) {
            Some(c) => {
                c.buffers += 1;
                c.bytes += inside;
                c.resident += resident;
            }
            None => out.push(Cover {
                name: s.name.clone(),
                buffers: 1,
                bytes: inside,
                resident,
            }),
        }
    }
    out.sort_by(|a, b| {
        b.resident
            .cmp(&a.resident)
            .then_with(|| b.bytes.cmp(&a.bytes))
    });
    out
}

/// A snapshot of the mappings with the process's `VmRSS` at the same moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub label: String,
    pub frame: u32,
    pub vm_rss_kib: u64,
    pub mappings: Vec<Mapping>,
    /// The named buffers at the same moment.
    pub spans: Vec<Span>,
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

    /// After a frame: keeps a snapshot when the process is larger than the last one kept. `spans`
    /// lists the named buffers and is called only when a snapshot is kept.
    pub fn sample(&mut self, spans: impl FnOnce() -> Vec<Span>) {
        self.frames += 1;
        let rss = crate::scale_resident::status_kib("VmRSS");
        let floor = self.best.as_ref().map_or(0, |b| b.vm_rss_kib);
        if self.best.is_none() || rss >= floor.saturating_add(STEP_KIB) {
            self.best = Some(Snapshot {
                label: "peak".to_string(),
                frame: self.frames,
                vm_rss_kib: rss,
                mappings: read_mappings(),
                spans: spans(),
            });
        }
    }

    /// The report: the peak snapshot and the end of the run, with `spans` the named buffers at
    /// the end.
    pub fn finish(self, spans: Vec<Span>) -> String {
        let end = Snapshot {
            label: "end of run".to_string(),
            frame: self.frames,
            vm_rss_kib: crate::scale_resident::status_kib("VmRSS"),
            mappings: read_mappings(),
            spans,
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
        out.push_str("# named buffers by mapping (the heap and each anonymous mapping of 1 MiB resident or more): bytes are the buffers' reservations inside the mapping (hash maps: capacity x entry size, an estimate); resident is page granular from the pagemap; unclaimed = mapping size less the named bytes, resident unclaimed = mapping rss less the named resident bytes\n");
        out.push_str(
            "point\tmapping\tstart\tsize_kib\trss_kib\tname\tbuffers\tbytes\tresident_bytes\n",
        );
        for snap in self.best.iter().chain(std::iter::once(&end)) {
            out.push_str(&attribution(snap));
        }
        out
    }
}

/// The attribution rows of one snapshot.
fn attribution(snap: &Snapshot) -> String {
    let mut out = String::new();
    for m in snap.mappings.iter().filter(|m| {
        let k = kind(&m.name);
        (k == "heap (brk)" || k == "anonymous mmap") && m.rss_kib >= 1024
    }) {
        let label = if kind(&m.name) == "heap (brk)" {
            "heap"
        } else {
            "anon"
        };
        let covers = cover(m.start, m.end, &snap.spans);
        let mut named = 0u64;
        let mut named_resident = 0u64;
        for c in &covers {
            named += c.bytes;
            named_resident += c.resident;
            out.push_str(&format!(
                "{}\t{label}\t{:x}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                snap.label, m.start, m.size_kib, m.rss_kib, c.name, c.buffers, c.bytes, c.resident
            ));
        }
        out.push_str(&format!(
            "{}\t{label}\t{:x}\t{}\t{}\tunclaimed\t0\t{}\t{}\n",
            snap.label,
            m.start,
            m.size_kib,
            m.rss_kib,
            (m.size_kib * 1024).saturating_sub(named),
            (m.rss_kib * 1024).saturating_sub(named_resident)
        ));
    }
    out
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
    fn mapping_addresses_are_parsed_from_the_header() {
        let m = parse_smaps(SAMPLE);
        assert_eq!((m[0].start, m[0].end), (0x55d0, 0x55e0));
    }

    fn span(name: &str, addr: usize, bytes: u64, resident: u64) -> Span {
        Span {
            name: name.to_string(),
            addr,
            bytes,
            resident,
        }
    }

    #[test]
    fn buffers_inside_a_mapping_are_grouped_by_name_and_clipped_at_its_edge() {
        let spans = [
            span("a", 100, 50, 50),
            span("a", 160, 20, 20),
            span("b", 190, 20, 20),
            span("outside", 300, 10, 10),
            span("empty", 120, 0, 0),
        ];
        let c = cover(100, 200, &spans);
        assert_eq!(c.len(), 2);
        assert_eq!(
            (c[0].name.as_str(), c[0].buffers, c[0].bytes, c[0].resident),
            ("a", 2, 70, 70)
        );
        // b has 10 of its 20 bytes inside, and half its resident bytes.
        assert_eq!(
            (c[1].name.as_str(), c[1].bytes, c[1].resident),
            ("b", 10, 10)
        );
    }

    #[test]
    fn the_report_names_the_unclaimed_part_of_a_large_mapping() {
        let snap = Snapshot {
            label: "end of run".to_string(),
            frame: 1,
            vm_rss_kib: 0,
            mappings: vec![Mapping {
                name: String::new(),
                start: 4096,
                end: 4096 + 2 * 1024 * 1024,
                size_kib: 2048,
                rss_kib: 2048,
                anonymous_kib: 2048,
            }],
            spans: vec![span("x", 4096, 1024 * 1024, 1024 * 1024)],
        };
        let text = attribution(&snap);
        assert!(text.contains("\tx\t1\t1048576\t1048576"));
        assert!(text.contains("\tunclaimed\t0\t1048576\t1048576"));
    }

    #[test]
    fn a_report_lists_every_kind_for_the_end_of_the_run() {
        let mut sampler = HeapSampler::new();
        sampler.sample(Vec::new);
        let text = sampler.finish(Vec::new());
        assert!(text.contains("peak\t1\t"));
        assert!(text.contains("end of run\t1\t"));
        assert!(text.contains("\theap (brk)\t"));
    }
}
