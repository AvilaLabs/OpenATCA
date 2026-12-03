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

/// Whether a process of `rss` KiB earns a snapshot when the one kept is `best` KiB (`None`
/// before the first): the first always, then each growth of [`STEP_KIB`] or more.
fn snapshot_due(best: Option<u64>, rss: u64) -> bool {
    match best {
        None => true,
        Some(floor) => rss >= floor.saturating_add(STEP_KIB),
    }
}

impl HeapSampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// After a frame: keeps a snapshot when the process is larger than the last one kept. `spans`
    /// lists the named buffers and is called only when a snapshot is kept.
    pub fn sample(&mut self, spans: impl FnOnce() -> Vec<Span>) {
        self.frames += 1;
        let rss = crate::scale_resident::status_kib("VmRSS");
        if snapshot_due(self.best.as_ref().map(|b| b.vm_rss_kib), rss) {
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
        report(self.best.as_ref(), &end)
    }
}

/// Whether a mapping is an anonymous one of 1 MiB resident or more, which the report lists.
fn is_large_anonymous(m: &Mapping) -> bool {
    kind(&m.name) == "anonymous mmap" && m.rss_kib >= 1024
}

/// The report text for the peak snapshot (if one was kept) and the end of the run.
fn report(best: Option<&Snapshot>, end: &Snapshot) -> String {
    let mut out = String::from(
        "# resident memory by mapping kind, KiB (--heap; /proc/self/smaps)\npoint\tframe\tvm_rss\tkind\tmappings\trss\tanonymous\n",
    );
    for snap in best.into_iter().chain(std::iter::once(end)) {
        out.push_str(&table(snap));
    }
    out.push_str("# anonymous mappings of 1 MiB resident or more at the end: size_kib rss_kib\n");
    for m in end.mappings.iter().filter(|m| is_large_anonymous(m)) {
        out.push_str(&format!("anon\t{}\t{}\n", m.size_kib, m.rss_kib));
    }
    out.push_str("# named buffers by mapping (the heap and each anonymous mapping of 1 MiB resident or more): bytes are the buffers' reservations inside the mapping (hash maps: capacity x entry size, an estimate); resident is page granular from the pagemap; unclaimed = mapping size less the named bytes, resident unclaimed = mapping rss less the named resident bytes\n");
    out.push_str(
        "point\tmapping\tstart\tsize_kib\trss_kib\tname\tbuffers\tbytes\tresident_bytes\n",
    );
    for snap in best.into_iter().chain(std::iter::once(end)) {
        out.push_str(&attribution(snap));
    }
    out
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

    fn mapping(name: &str, start: usize, size: u64, rss: u64, anon: u64) -> Mapping {
        Mapping {
            name: name.to_string(),
            start,
            end: start + 4096,
            size_kib: size,
            rss_kib: rss,
            anonymous_kib: anon,
        }
    }

    #[test]
    fn heap_stack_and_other_bracketed_names_have_their_own_kinds() {
        assert_eq!(kind("[heap]"), "heap (brk)");
        assert_eq!(kind("[stack]"), "stack");
        assert_eq!(kind("[vdso]"), "kernel pages");
        assert_eq!(kind("[vvar]"), "kernel pages");
        assert_eq!(kind(""), "anonymous mmap");
        assert_eq!(kind("/usr/lib/libc.so.6"), "file backed");
        assert_eq!(kind("libc[1]"), "file backed");
    }

    #[test]
    fn lines_that_are_not_headers_start_no_mapping() {
        let text = "\
55d0-55e0 rw-p 00000000 00:00 0 [heap]
Size: 8 kB
zz-zz 1 2 3
beef 1 2 3
ab-cd: 7 kB
VmFlags: rd wr
Rss: 4 kB
";
        let m = parse_smaps(text);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].size_kib, m[0].rss_kib), (8, 4));
        assert_eq!(m[0].name, "[heap]");
    }

    #[test]
    fn the_process_has_mappings_with_resident_pages() {
        let m = read_mappings();
        assert!(m.iter().any(|m| m.rss_kib > 0));
        assert!(m.iter().any(|m| kind(&m.name) == "stack"));
    }

    #[test]
    fn a_snapshot_is_due_for_the_first_sample_and_each_step_of_growth() {
        assert!(snapshot_due(None, 0));
        assert!(snapshot_due(Some(1000), 1000 + STEP_KIB));
        assert!(snapshot_due(Some(1000), 5000));
        assert!(!snapshot_due(Some(1000), 1000 + STEP_KIB - 1));
        assert!(!snapshot_due(Some(1000), 1000));
        assert!(!snapshot_due(Some(1000), 0));
        assert!(snapshot_due(Some(u64::MAX), u64::MAX));
    }

    fn table_snapshot() -> Snapshot {
        Snapshot {
            label: "peak".to_string(),
            frame: 3,
            vm_rss_kib: 9000,
            mappings: vec![
                mapping("[heap]", 0x1000, 5000, 4000, 3000),
                mapping("", 0x2000, 100, 10, 10),
                mapping("", 0x3000, 4096, 2048, 2048),
                mapping("/lib/a.so", 0x4000, 800, 700, 5),
                mapping("/lib/b.so", 0x5000, 80, 70, 1),
                mapping("[stack]", 0x6000, 132, 100, 100),
                mapping("[vdso]", 0x7000, 8, 4, 0),
            ],
            spans: Vec::new(),
        }
    }

    #[test]
    fn the_table_counts_and_sums_each_kind_of_mapping_alone() {
        let text = table(&table_snapshot());
        assert_eq!(
            text,
            "peak\t3\t9000\theap (brk)\t1\t4000\t3000\n\
             peak\t3\t9000\tanonymous mmap\t2\t2058\t2058\n\
             peak\t3\t9000\tfile backed\t2\t770\t6\n\
             peak\t3\t9000\tstack\t1\t100\t100\n\
             peak\t3\t9000\tkernel pages\t1\t4\t0\n"
        );
    }

    #[test]
    fn the_attribution_lists_the_heap_and_large_anonymous_mappings_only() {
        let mut snap = table_snapshot();
        snap.mappings.push(mapping("", 0x8000, 2048, 1023, 1023));
        snap.mappings
            .push(mapping("[heap]", 0x9000, 2048, 1023, 1023));
        snap.mappings
            .push(mapping("[heap]", 0xa000, 2048, 1024, 1024));
        snap.spans = vec![Span {
            name: "x".to_string(),
            addr: 0x1000,
            bytes: 1024,
            resident: 512,
        }];
        let text = attribution(&snap);
        assert_eq!(
            text,
            "peak\theap\t1000\t5000\t4000\tx\t1\t1024\t512\n\
             peak\theap\t1000\t5000\t4000\tunclaimed\t0\t5118976\t4095488\n\
             peak\tanon\t3000\t4096\t2048\tunclaimed\t0\t4194304\t2097152\n\
             peak\theap\ta000\t2048\t1024\tunclaimed\t0\t2097152\t1048576\n"
        );
    }

    #[test]
    fn large_anonymous_means_anonymous_and_a_mebibyte_resident() {
        assert!(is_large_anonymous(&mapping("", 0, 2048, 1024, 0)));
        assert!(!is_large_anonymous(&mapping("", 0, 2048, 1023, 0)));
        assert!(!is_large_anonymous(&mapping("[heap]", 0, 2048, 5000, 0)));
        assert!(!is_large_anonymous(&mapping("/lib/a.so", 0, 2048, 5000, 0)));
    }

    #[test]
    fn the_report_lists_the_peak_and_the_end_and_the_large_anonymous_mappings_once() {
        let peak = table_snapshot();
        let mut end = table_snapshot();
        end.label = "end of run".to_string();
        end.frame = 4;
        let with_peak = report(Some(&peak), &end);
        let without = report(None, &end);
        assert_eq!(with_peak.matches("\npeak\t3\t9000\t").count(), 5);
        assert_eq!(with_peak.matches("\nend of run\t4\t9000\t").count(), 5);
        assert_eq!(without.matches("\npeak\t").count(), 0);
        assert_eq!(without.matches("\nend of run\t4\t9000\t").count(), 5);
        assert_eq!(with_peak.matches("\nanon\t4096\t2048\n").count(), 1);
        assert_eq!(with_peak.matches("\nanon\t").count(), 1);
        assert_eq!(with_peak.matches("\tunclaimed\t").count(), 4);
        assert_eq!(without.matches("\tunclaimed\t").count(), 2);
    }
}
