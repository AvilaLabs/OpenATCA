//! Start-time memory guard. Every preallocated table is written once, a page at a time, before
//! the first input is admitted, so a machine short of memory fails at start and not mid-shift.
//! Linux commits physical pages on first write; reserving capacity alone proves nothing.
//!
//! Safe Rust only: the spare capacity of a `Vec` is written with zeroed `MaybeUninit` values.
//! Existing elements and `len` are never touched. A failed page commit cannot be caught in the
//! process; the cgroup ceiling in the deployment unit turns it into a visible start failure.

use std::mem::{size_of, MaybeUninit};

/// Page size assumed for the stride. 4 KiB is the smallest page in use; a larger real page is
/// only touched more often than needed.
pub const PAGE_BYTES: usize = 4096;

/// Run-time switch, carried beside the run profile until it can live inside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryGuardProfile {
    /// Write every page of every reserved table before admitting input.
    pub prefault_at_start: bool,
    /// Cgroup `MemoryMax` of the session unit, when known, for the start-time line.
    pub ceiling_bytes: Option<u64>,
}

/// What one table reserved and what was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableReport {
    /// Bytes of the whole reservation (`capacity * size_of::<T>()`).
    pub reserved_bytes: usize,
    /// Bytes of spare capacity, the part prefault writes over.
    pub spare_bytes: usize,
    /// Pages covered: `ceil(spare_bytes / PAGE_BYTES)`.
    pub pages: usize,
    /// Slot writes issued to cover those pages.
    pub writes: usize,
}

/// A table that can be prefaulted.
pub trait Prefault {
    /// Bytes reserved by the table, measured from its capacity; writes nothing.
    fn reserved_bytes(&self) -> usize;
    fn prefault(&mut self) -> TableReport;
}

/// Slots between writes so that every page of the spare region holds at least one written byte.
fn stride_slots(size: usize) -> usize {
    (PAGE_BYTES / size).max(1)
}

/// Writes one zeroed slot per page across `spare_slots` slots of `size` bytes through `set`, and
/// the last slot when the stride skipped past it. Returns the number of writes.
fn touch_slots(size: usize, spare_slots: usize, set: &mut dyn FnMut(usize)) -> usize {
    if size == 0 || spare_slots == 0 {
        return 0;
    }
    let stride = stride_slots(size);
    let mut writes = 0;
    for index in (0..spare_slots).step_by(stride) {
        set(index);
        writes += 1;
    }
    // The final slot closes the tail page when the stride skipped past it.
    if (spare_slots - 1) % stride != 0 {
        set(spare_slots - 1);
        writes += 1;
    }
    writes
}

fn report(size: usize, capacity: usize, len: usize, writes: usize) -> TableReport {
    let spare_bytes = capacity.saturating_sub(len).saturating_mul(size);
    TableReport {
        reserved_bytes: capacity.saturating_mul(size),
        spare_bytes,
        pages: spare_bytes.div_ceil(PAGE_BYTES),
        writes,
    }
}

impl<T> Prefault for Vec<T> {
    fn reserved_bytes(&self) -> usize {
        self.capacity().saturating_mul(size_of::<T>())
    }

    fn prefault(&mut self) -> TableReport {
        let (size, capacity, len) = (size_of::<T>(), self.capacity(), self.len());
        let spare = self.spare_capacity_mut();
        let writes = touch_slots(size, spare.len(), &mut |i| {
            if let Some(slot) = spare.get_mut(i) {
                *slot = MaybeUninit::zeroed();
            }
        });
        report(size, capacity, len, writes)
    }
}

/// Owner of preallocated tables: lists each one, by name, to the visitor. The memory report of
/// the scale tool reads the same list.
pub trait ReservedTables {
    fn visit_tables(&mut self, visit: &mut dyn FnMut(&'static str, &mut dyn Prefault));
}

/// The path of this process's cgroup (version 2) from the text of `/proc/self/cgroup`.
pub fn parse_cgroup_path(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
}

/// The byte limit in the text of a cgroup `memory.max` file; `max` (no limit) and junk are `None`.
pub fn parse_cgroup_ceiling(memory_max: &str) -> Option<u64> {
    memory_max.trim().parse::<u64>().ok()
}

/// The ceiling of the cgroup that `proc_cgroup` (a `/proc/<pid>/cgroup` file) names, read under
/// `cgroup_root`; `None` when either file is missing or the cgroup has no limit.
pub fn cgroup_ceiling_of(
    proc_cgroup: &std::path::Path,
    cgroup_root: &std::path::Path,
) -> Option<u64> {
    // seal-allow: a /proc file naming the process's own cgroup; it holds no sealed data.
    let cgroups = std::fs::read_to_string(proc_cgroup).ok()?;
    let path = parse_cgroup_path(&cgroups)?;
    read_cgroup_ceiling(&cgroup_root.join(path.trim_start_matches('/')))
}

/// The ceiling in `<cgroup_dir>/memory.max`; `None` when the file is missing, unreadable, `max`
/// or not a number.
pub fn read_cgroup_ceiling(cgroup_dir: &std::path::Path) -> Option<u64> {
    // seal-allow: the cgroup's own memory.max control file; it holds no sealed data.
    parse_cgroup_ceiling(&std::fs::read_to_string(cgroup_dir.join("memory.max")).ok()?)
}

/// Totals across every table, with per-table lines in visit order.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PrefaultReport {
    pub tables: Vec<(&'static str, TableReport)>,
    pub reserved_bytes: usize,
    pub prefaulted_bytes: usize,
}

/// Total reserved bytes, without writing anything.
pub fn reserved_bytes(owner: &mut dyn ReservedTables) -> usize {
    let mut total = 0usize;
    owner.visit_tables(&mut |_, table| {
        total = total.saturating_add(table.reserved_bytes());
    });
    total
}

/// Write every page of every table once. Call after the runtime is built, before input.
pub fn prefault_all(owner: &mut dyn ReservedTables) -> PrefaultReport {
    let mut report = PrefaultReport::default();
    owner.visit_tables(&mut |name, table| {
        let table_report = table.prefault();
        report.reserved_bytes = report
            .reserved_bytes
            .saturating_add(table_report.reserved_bytes);
        report.prefaulted_bytes = report
            .prefaulted_bytes
            .saturating_add(table_report.spare_bytes);
        report.tables.push((name, table_report));
    });
    report
}

/// One start-time line for the technician: reserved, prefaulted, ceiling and headroom.
pub fn start_line(report: &PrefaultReport, profile: &MemoryGuardProfile) -> String {
    let ceiling = match profile.ceiling_bytes {
        Some(bytes) => format!("ceiling={bytes}"),
        None => "ceiling=unknown".to_string(),
    };
    let headroom = match profile.ceiling_bytes {
        Some(bytes) => format!(
            " headroom={}",
            i128::from(bytes) - report.reserved_bytes as i128
        ),
        None => String::new(),
    };
    format!(
        "memory: reserved={} prefaulted={} {ceiling}{headroom}",
        report.reserved_bytes, report.prefaulted_bytes
    )
}

/// Bytes of address space a session of the rendered profile maps for each of its tracks, from before
/// its runtime is built to the end of its first frame, with the margin. Measured on the 12,288-track
/// rendered profile by `tests/os_faults.rs`: 313,828 kB, which is 26,150 bytes a track. It holds the
/// surveillance tables (121 MiB, OA-REG-061), the conflict probe's (110 MiB), and what the first
/// frame reserves after the start line (the presentation tables and the log's writer, 90 MB), which
/// is why a probe of the 121 MiB alone would let a start through that the first frame then aborts.
/// 27,648 is 27 KiB a track, 5.7 percent above the measure. The drill fails if a profile maps more.
pub const START_BYTES_PER_TRACK: usize = 27_648;

// The figure covers the 12,288-track rendered profile at its measured 313,828 kB.
const _: () = assert!(START_BYTES_PER_TRACK * 12_288 >= 313_828 * 1024);

/// The address space the start probe asks for in one request. 1 MiB is over the 128 KiB mapping
/// threshold `oa-malloc-tune` fixes, so each request is its own mapping and is given back whole.
pub const PROBE_CHUNK_BYTES: usize = 1 << 20;

/// What the start probe found.
// A7.2: cold struct, size guard waived; one per start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartShortfall {
    pub needed: usize,
    pub got: usize,
    pub tracks: usize,
    /// The address space the process may map, from its own limits, when it has one.
    pub limit: Option<u64>,
}

/// The end of the refusal, in `docs/operations/messages.toml` as MSG-703.
const START_REFUSED_END: &str = " - REPORT TO TECHNICIAN";

impl StartShortfall {
    /// The reason a start is refused with: what was needed, what was had, and the limit in force.
    pub fn text(&self) -> String {
        let limit = self.limit.map_or_else(
            || "no address space limit is set".to_owned(),
            |bytes| format!("the process may map {bytes} bytes"),
        );
        format!(
            "START REFUSED: CANNOT RESERVE {} BYTES FOR {} TRACKS, ONLY {} WERE GIVEN ({limit}){START_REFUSED_END}",
            self.needed, self.tracks, self.got
        )
    }
}

/// The soft address space limit in the text of `/proc/<pid>/limits`; unlimited and junk are `None`.
pub fn parse_address_space_limit(limits: &str) -> Option<u64> {
    let line = limits
        .lines()
        .find(|l| l.starts_with("Max address space"))?;
    line.split_whitespace().nth(3)?.parse().ok()
}

/// Asks for `needed` bytes of address space, in [`PROBE_CHUNK_BYTES`] requests, holds them for an
/// instant and gives them back; returns the bytes given. Nothing is written, so a cgroup ceiling is
/// not tested here (the prefault is for that); an address space or data limit is. A request that
/// fails ends the probe: the allocator would have aborted the process on the same request.
pub fn probe_address_space(needed: usize) -> usize {
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut got = 0usize;
    while got < needed {
        let want = (needed - got).min(PROBE_CHUNK_BYTES);
        let mut chunk: Vec<u8> = Vec::new();
        if chunk.try_reserve_exact(want).is_err() || held.try_reserve(1).is_err() {
            break;
        }
        got += want;
        held.push(chunk);
    }
    got
}

/// Refuses a start whose tables the process cannot reserve, with the reason, before any is built.
/// Without it the first table that does not fit ends the process in the allocator's abort, which
/// names a size and nothing else.
pub fn require_room(tracks: usize) -> Result<(), StartShortfall> {
    let needed = tracks.saturating_mul(START_BYTES_PER_TRACK);
    let got = probe_address_space(needed);
    if got >= needed {
        return Ok(());
    }
    // seal-allow: the process's own limits file; it holds no sealed data.
    let limit = std::fs::read_to_string("/proc/self/limits")
        .ok()
        .and_then(|text| parse_address_space_limit(&text));
    Err(StartShortfall {
        needed,
        got,
        tracks,
        limit,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn vec_with(cap: usize, len: usize) -> Vec<u64> {
        let mut v = Vec::with_capacity(cap);
        v.extend((0..len as u64).map(|i| i * 3 + 1));
        v
    }

    // REQ: OA-REG-063

    #[test]
    fn profile_default_is_off() {
        let p = MemoryGuardProfile::default();
        assert!(!p.prefault_at_start);
        assert_eq!(p.ceiling_bytes, None);
    }

    // REQ: OA-REG-063

    #[test]
    fn page_counts_at_and_around_each_boundary() {
        // u64 slots: 512 per page.
        for (spare, pages) in [
            (0, 0),
            (1, 1),
            (511, 1),
            (512, 1),
            (513, 2),
            (1024, 2),
            (1025, 3),
        ] {
            let mut v = vec_with(spare, 0);
            let cap = v.capacity();
            let r = v.prefault();
            assert_eq!(r.spare_bytes, cap * 8);
            assert_eq!(r.pages, (cap * 8).div_ceil(PAGE_BYTES));
            if cap == spare {
                assert_eq!(r.pages, pages);
            }
        }
    }

    // REQ: OA-REG-063

    #[test]
    fn exact_pages_for_known_spare() {
        let mut v: Vec<u8> = Vec::with_capacity(3 * PAGE_BYTES);
        let cap = v.capacity();
        let r = v.prefault();
        assert_eq!(r.spare_bytes, cap);
        assert_eq!(r.pages, cap.div_ceil(PAGE_BYTES));
        let mut w: Vec<u8> = Vec::with_capacity(PAGE_BYTES + 1);
        let r = w.prefault();
        assert_eq!(r.pages, w.capacity().div_ceil(PAGE_BYTES));
        assert!(r.pages >= 2);
    }

    // REQ: OA-REG-063

    #[test]
    fn full_vec_and_zero_capacity_touch_nothing() {
        let mut full = vec_with(100, 0);
        full.extend(0..full.capacity() as u64);
        assert_eq!(full.len(), full.capacity());
        let r = full.prefault();
        assert_eq!((r.spare_bytes, r.pages, r.writes), (0, 0, 0));
        assert_eq!(r.reserved_bytes, full.capacity() * 8);

        let mut empty: Vec<u64> = Vec::new();
        let r = empty.prefault();
        assert_eq!(
            r,
            TableReport {
                reserved_bytes: 0,
                spare_bytes: 0,
                pages: 0,
                writes: 0
            }
        );
    }

    // REQ: OA-REG-063

    #[test]
    fn len_and_contents_are_unchanged() {
        let mut v = vec_with(5000, 1234);
        let before = v.clone();
        let cap = v.capacity();
        let r = v.prefault();
        assert_eq!(v, before);
        assert_eq!(v.len(), 1234);
        assert_eq!(v.capacity(), cap);
        assert_eq!(r.spare_bytes, (cap - 1234) * 8);
    }

    // REQ: OA-REG-063

    #[test]
    fn writes_cover_stride_and_tail() {
        // 512 u64 slots a page: 1 spare slot -> 1 write; 513 -> slots 0, 512 -> 2.
        let mut v: Vec<u64> = Vec::with_capacity(513);
        let cap = v.capacity();
        let r = v.prefault();
        // writes at 0, 512, ... plus the tail slot when it is not on the stride.
        let expect = (cap - 1) / 512 + 1 + usize::from((cap - 1) % 512 != 0);
        assert_eq!(r.writes, expect);
        let mut one: Vec<u64> = Vec::with_capacity(1);
        assert_eq!(one.prefault().writes, 1);
    }

    // REQ: OA-REG-063

    #[test]
    fn tail_slot_is_written_when_off_stride() {
        // 600 u64 slots: stride 512 writes slots 0 and 512; slot 599 is a third, tail write.
        let mut v: Vec<u64> = Vec::with_capacity(600);
        assert_eq!(v.capacity(), 600);
        assert_eq!(v.prefault().writes, 3);
        // 513 slots end on the stride (512), so no tail write: slots 0 and 512 only.
        let mut w: Vec<u64> = Vec::with_capacity(513);
        assert_eq!(w.capacity(), 513);
        assert_eq!(w.prefault().writes, 2);
        // 512 slots: one stride write at 0, tail slot 511 is off stride: 2 writes.
        let mut x: Vec<u64> = Vec::with_capacity(512);
        assert_eq!(x.capacity(), 512);
        assert_eq!(x.prefault().writes, 2);
    }

    // REQ: OA-REG-063

    #[test]
    fn large_elements_are_written_every_slot() {
        let mut v: Vec<[u8; 8192]> = Vec::with_capacity(3);
        let cap = v.capacity();
        let r = v.prefault();
        assert_eq!(r.writes, cap);
        assert_eq!(r.pages, cap * 2);
    }

    // REQ: OA-REG-063

    #[test]
    fn zero_sized_elements_touch_nothing() {
        let mut v: Vec<()> = Vec::with_capacity(10);
        let r = v.prefault();
        assert_eq!(
            (r.reserved_bytes, r.spare_bytes, r.pages, r.writes),
            (0, 0, 0, 0)
        );
    }

    struct Owner {
        a: Vec<u64>,
        b: Vec<u8>,
    }

    impl ReservedTables for Owner {
        fn visit_tables(&mut self, visit: &mut dyn FnMut(&'static str, &mut dyn Prefault)) {
            visit("a", &mut self.a);
            visit("b", &mut self.b);
        }
    }

    // REQ: OA-REG-063

    #[test]
    fn totals_sum_across_tables() {
        let mut o = Owner {
            a: vec_with(1000, 10),
            b: Vec::with_capacity(5000),
        };
        let (ca, cb) = (o.a.capacity(), o.b.capacity());
        let r = prefault_all(&mut o);
        assert_eq!(r.tables.len(), 2);
        assert_eq!(r.tables.first().map(|t| t.0), Some("a"));
        assert_eq!(r.reserved_bytes, ca * 8 + cb);
        assert_eq!(r.prefaulted_bytes, (ca - 10) * 8 + cb);
        assert_eq!(reserved_bytes(&mut o), ca * 8 + cb);
        assert_eq!(o.a.len(), 10);
    }

    // REQ: OA-REG-063

    #[test]
    fn start_line_text() {
        let report = PrefaultReport {
            tables: Vec::new(),
            reserved_bytes: 1000,
            prefaulted_bytes: 900,
        };
        let known = MemoryGuardProfile {
            prefault_at_start: true,
            ceiling_bytes: Some(1250),
        };
        assert_eq!(
            start_line(&report, &known),
            "memory: reserved=1000 prefaulted=900 ceiling=1250 headroom=250"
        );
        assert_eq!(
            start_line(&report, &MemoryGuardProfile::default()),
            "memory: reserved=1000 prefaulted=900 ceiling=unknown"
        );
        let tight = MemoryGuardProfile {
            prefault_at_start: true,
            ceiling_bytes: Some(900),
        };
        assert!(start_line(&report, &tight).ends_with("headroom=-100"));
    }

    // REQ: OA-REG-063

    #[test]
    fn cgroup_text_parsing() {
        assert_eq!(
            parse_cgroup_path("0::/system.slice/oa.service\n"),
            Some("/system.slice/oa.service")
        );
        assert_eq!(parse_cgroup_path("12:cpu:/x\n0::/y\n"), Some("/y"));
        assert_eq!(parse_cgroup_path("12:cpu:/x\n"), None);
        assert_eq!(parse_cgroup_ceiling("5368709120\n"), Some(5_368_709_120));
        assert_eq!(parse_cgroup_ceiling("  42 \n"), Some(42));
        assert_eq!(parse_cgroup_ceiling("max\n"), None);
        assert_eq!(parse_cgroup_ceiling("12x"), None);
        assert_eq!(parse_cgroup_ceiling(""), None);
    }

    // REQ: OA-REG-063

    #[test]
    fn ceiling_is_read_from_a_cgroup_directory() {
        let dir = std::env::temp_dir().join(format!("oa-memguard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("memory.max");
        std::fs::write(&file, "147849216\n").unwrap();
        assert_eq!(read_cgroup_ceiling(&dir), Some(147_849_216));
        std::fs::write(&file, "max\n").unwrap();
        assert_eq!(read_cgroup_ceiling(&dir), None);
        std::fs::write(&file, "junk").unwrap();
        assert_eq!(read_cgroup_ceiling(&dir), None);
        // Unreadable: the control file is a directory.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(read_cgroup_ceiling(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
        // Missing.
        assert_eq!(read_cgroup_ceiling(&dir), None);
    }

    // REQ: OA-REG-063

    #[test]
    fn ceiling_follows_the_proc_cgroup_file() {
        let dir = std::env::temp_dir().join(format!("oa-memguard-proc-{}", std::process::id()));
        let unit = dir.join("root/system.slice/oa.service");
        std::fs::create_dir_all(&unit).unwrap();
        std::fs::write(unit.join("memory.max"), "4096\n").unwrap();
        let proc_file = dir.join("cgroup");
        std::fs::write(&proc_file, "0::/system.slice/oa.service\n").unwrap();
        assert_eq!(cgroup_ceiling_of(&proc_file, &dir.join("root")), Some(4096));
        std::fs::write(&proc_file, "12:cpu:/x\n").unwrap();
        assert_eq!(cgroup_ceiling_of(&proc_file, &dir.join("root")), None);
        assert_eq!(
            cgroup_ceiling_of(&dir.join("absent"), &dir.join("root")),
            None
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // REQ: OA-REG-063

    #[test]
    fn touch_slots_writes_the_exact_indices() {
        let mut seen = Vec::new();
        assert_eq!(touch_slots(8, 600, &mut |i| seen.push(i)), 3);
        assert_eq!(seen, vec![0, 512, 599]);
        seen.clear();
        assert_eq!(touch_slots(8, 513, &mut |i| seen.push(i)), 2);
        assert_eq!(seen, vec![0, 512]);
        seen.clear();
        assert_eq!(touch_slots(8, 512, &mut |i| seen.push(i)), 2);
        assert_eq!(seen, vec![0, 511]);
        seen.clear();
        assert_eq!(touch_slots(8, 1, &mut |i| seen.push(i)), 1);
        assert_eq!(seen, vec![0]);
        seen.clear();
        assert_eq!(touch_slots(8192, 3, &mut |i| seen.push(i)), 3);
        assert_eq!(seen, vec![0, 1, 2]);
        assert_eq!(touch_slots(0, 5, &mut |_| {}), 0);
        assert_eq!(touch_slots(8, 0, &mut |_| {}), 0);
    }

    // REQ: OA-REG-112

    #[test]
    fn the_address_space_limit_is_read_from_the_limits_text() {
        let text = "Limit                     Soft Limit           Hard Limit           Units     \n\
                    Max file size             unlimited            unlimited            bytes     \n\
                    Max address space         67108864             unlimited            bytes     \n";
        assert_eq!(parse_address_space_limit(text), Some(67_108_864));
        let none = text.replace("67108864 ", "unlimited");
        assert_eq!(parse_address_space_limit(&none), None);
        assert_eq!(parse_address_space_limit("Max address space"), None);
        assert_eq!(parse_address_space_limit(""), None);
    }

    // REQ: OA-REG-112

    #[test]
    fn the_probe_gives_back_what_it_asked_for_and_asks_for_nothing_when_nothing_is_needed() {
        assert_eq!(probe_address_space(0), 0);
        // A request that is not a whole number of chunks is asked for whole.
        assert_eq!(
            probe_address_space(PROBE_CHUNK_BYTES + 5),
            PROBE_CHUNK_BYTES + 5
        );
        assert_eq!(require_room(0), Ok(()));
        assert_eq!(require_room(32), Ok(()));
    }

    // REQ: OA-REG-112

    #[test]
    fn a_shortfall_names_what_was_needed_what_was_given_the_limit_and_the_technician() {
        let short = StartShortfall {
            needed: 132_120_576,
            got: 51_380_224,
            tracks: 12_288,
            limit: Some(67_108_864),
        };
        assert_eq!(
            short.text(),
            "START REFUSED: CANNOT RESERVE 132120576 BYTES FOR 12288 TRACKS, ONLY 51380224 WERE GIVEN (the process may map 67108864 bytes) - REPORT TO TECHNICIAN"
        );
        let unknown = StartShortfall {
            limit: None,
            ..short
        };
        assert!(unknown.text().contains("(no address space limit is set)"));
    }
}
