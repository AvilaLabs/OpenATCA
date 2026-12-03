//! The per-structure memory report of the scale tool (performance track, Phase 1): it reads the
//! structures and leaves every safety output alone, and its rows come from `size_of` and the
//! buffers themselves.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::runtime::{FlightEvidence, RegionalFrame};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_memory::{MemoryReport, Rows, FRAME, RUNTIME};
use oa_regional_session::scale_resident::{status_kib, Pagemap, PAGE_BYTES};
use oa_regional_session::scale_run::{run_observed, RunConfig};

fn small(render: bool, msaw: bool) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 20_261_201,
            aircraft: 60,
            variant: LoadVariant::Conus,
        },
        seconds: 6,
        warmup_s: 12,
        render,
        msaw,
        ca_reference: false,
    }
}

/// Every frame of a run as the text the frame's own `Debug` prints (the frame holds floats that
/// may be NaN, so equality of the text is the byte comparison), and its raster or state hash.
fn frames_of(config: &RunConfig, memory: bool) -> (Vec<(String, [u8; 32])>, Option<MemoryReport>) {
    let mut frames: Vec<(String, [u8; 32])> = Vec::new();
    let (_, report) = run_observed(
        config,
        memory,
        |_| {},
        |frame: &RegionalFrame| {
            frames.push((format!("{frame:?}"), frame.surveillance.frame_sha256));
        },
    )
    .unwrap();
    (frames, report)
}

// REQ: OA-REG-070

#[test]
fn scale_memory_report_on_and_off_gives_identical_frames_and_receipts() {
    for (render, msaw) in [(false, false), (true, false), (false, true)] {
        let config = small(render, msaw);
        let (off, none) = frames_of(&config, false);
        let (on, report) = frames_of(&config, true);
        assert!(none.is_none());
        assert!(report.is_some());
        assert_eq!(off.len(), 18);
        assert_eq!(off, on, "render {render} msaw {msaw}");
    }
}

// REQ: OA-REG-070

#[test]
fn scale_memory_rows_come_from_size_of_and_the_buffers() {
    let (_, report) = frames_of(&small(false, true), true);
    let report = report.unwrap();
    assert_eq!(report.frames_sampled, 18);
    assert_eq!(report.peak_tracks, 60);
    assert_eq!(report.tentative_by_frame.len(), 18);
    assert_eq!(
        report.tentative_by_frame.iter().copied().max(),
        Some(report.peak_tentative_tracks)
    );
    // Sorted by reserved bytes, largest first.
    for pair in report.rows.windows(2) {
        assert!(pair[0].reserved_bytes >= pair[1].reserved_bytes);
    }
    let row = |name: &str| {
        report
            .rows
            .iter()
            .find(|r| r.name == name)
            .expect("the row is in the report")
    };
    // The element size of the per-frame evidence is the compiler's, and its use is the track count.
    let evidence = row("FlightEvidence rows (frame.flights)");
    assert_eq!(evidence.holder, FRAME);
    assert_eq!(evidence.elem_bytes, core::mem::size_of::<FlightEvidence>());
    assert_eq!(evidence.peak_used_bytes, 60 * evidence.elem_bytes as u64);
    // The table reserves one row per exported track, not the profile's track capacity.
    assert_eq!(evidence.reserved_bytes, evidence.peak_used_bytes);
    // A table sized to the profile reserves more than the run used.
    let pairs = row("CA candidate pairs");
    assert_eq!(pairs.holder, RUNTIME);
    assert_eq!(pairs.elem_bytes, 16);
    assert!(pairs.reserved_bytes > pairs.peak_used_bytes);
    // The structures private to other crates are in the report: the flight key indexes (three
    // power-of-two cell arrays of 4 bytes) and the scope's target set, scene index and scratch.
    let indexes = row("flight table: key indexes");
    assert_eq!(indexes.columns, 3);
    assert_eq!(indexes.elem_bytes, 12);
    assert!(indexes.reserved_bytes > 0);
    for name in ["scope target set", "scene index", "scope label scratch"] {
        assert!(row(name).reserved_bytes > 0, "{name}");
    }
    // The raster buffers are empty until a frame is drawn, which this run does not do.
    row("scope raster row order");
    row("scope static background cache");
    // A tracker column group reserves its profile capacity and used the slots of 60 tracks.
    let cols = row("tracker per-track columns");
    assert!(cols.columns > 10);
    assert!(cols.peak_used_bytes > 0);
    assert!(cols.peak_used_bytes < cols.reserved_bytes);
    // The model is walked: both copies are present and equal in size.
    assert!(!report.model_runtime.is_empty());
    // The two copies hold the same tables; their capacities may differ (a copy reserves what it
    // holds), their use does not.
    let used = |t: &[(&str, oa_regional_session::scale_memory::Bytes)]| {
        t.iter()
            .map(|(n, b)| (n.to_string(), b.used))
            .collect::<Vec<_>>()
    };
    assert_eq!(used(&report.model_runtime), used(&report.model_replay));
    let total: u64 = report.model_runtime.iter().map(|(_, b)| b.reserved).sum();
    assert_eq!(row("airspace model (runtime)").reserved_bytes, total);
    assert!(total > 0);
    // MSAW buffers appear only because MSAW is on.
    assert!(report.rows.iter().any(|r| r.name == "MSAW sample points"));
    let (_, plain) = frames_of(&small(false, false), true);
    assert!(!plain
        .unwrap()
        .rows
        .iter()
        .any(|r| r.name == "MSAW sample points"));
}

// REQ: OA-REG-070

#[test]
fn scale_memory_flight_table_rows_have_their_exact_names_and_element_sizes() {
    let (_, report) = frames_of(&small(false, false), true);
    let report = report.unwrap();
    let expected: [(&str, usize); 5] = [
        (
            "flight table: flights",
            core::mem::size_of::<oa_flight::Flight>(),
        ),
        ("flight table: free stack", core::mem::size_of::<u32>()),
        (
            "flight table: refusal log",
            core::mem::size_of::<oa_flight::Refusal>(),
        ),
        (
            "flight table: conflict log",
            core::mem::size_of::<oa_flight::Conflict>(),
        ),
        (
            "flight table: removal log",
            core::mem::size_of::<oa_flight::Removal>(),
        ),
    ];
    for (name, elem) in expected {
        let rows: Vec<_> = report.rows.iter().filter(|r| r.name == name).collect();
        assert_eq!(rows.len(), 1, "{name}");
        let row = rows[0];
        assert_eq!(row.holder, RUNTIME, "{name}");
        assert_eq!(row.columns, 1, "{name}");
        assert_eq!(row.elem_bytes, elem, "{name}");
        let capacity = row.capacity.expect("one buffer has one capacity");
        assert!(capacity > 0, "{name}");
        assert_eq!(row.reserved_bytes, (capacity * elem) as u64, "{name}");
        assert!(row.peak_used_bytes <= row.reserved_bytes, "{name}");
    }
    // The flight table holds slots for its profile, whose free stack starts full: every slot
    // is free at the first frame, so the stack's length is its capacity.
    let free = report
        .rows
        .iter()
        .find(|r| r.name == "flight table: free stack")
        .unwrap();
    assert!(free.peak_used_bytes > 0);
}

// REQ: OA-REG-070

#[test]
fn scale_memory_scope_list_and_map_rows_pin_their_columns_and_entry_sizes() {
    let (_, report) = frames_of(&small(false, false), true);
    let report = report.unwrap();
    let row = |name: &str| {
        let rows: Vec<_> = report.rows.iter().filter(|r| r.name == name).collect();
        assert_eq!(rows.len(), 1, "{name}");
        rows[0]
    };
    // (name, columns, bytes of one element across the columns)
    for (name, columns, elem) in [
        ("scope display list: lines", 7, 19),
        ("scope display list: rects", 6, 18),
        ("scope display list: circles", 5, 14),
        ("scope display list: polylines", 7, 19),
        ("scope display list: texts", 9, 21),
    ] {
        let r = row(name);
        assert_eq!(r.holder, RUNTIME, "{name}");
        assert_eq!(r.columns, columns, "{name}");
        assert_eq!(r.elem_bytes, elem, "{name}");
    }
    // A map's row is a lower bound: a u32 key plus the value, one entry per element, all used.
    for (name, elem) in [
        ("baro_seen map", 4 + 16),
        ("track_callsigns map", 4 + 16),
        ("ground_transitions map", 4 + 24),
    ] {
        let r = row(name);
        assert_eq!(r.columns, 1, "{name}");
        assert_eq!(r.elem_bytes, elem, "{name}");
        assert_eq!(r.reserved_bytes, r.peak_used_bytes, "{name}");
        assert_eq!(r.reserved_bytes % elem as u64, 0, "{name}");
    }
    assert!(row("track_callsigns map").reserved_bytes > 0);
}

// REQ: OA-REG-070

#[test]
fn scale_memory_tsv_has_a_header_and_twelve_columns_per_structure() {
    let (_, report) = frames_of(&small(false, false), true);
    let text = report.unwrap().to_tsv();
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("# memory report"));
    let header = lines.next().unwrap();
    assert!(header.starts_with("structure\tholder\tcolumns\telem_bytes\tcapacity\treserved_bytes"));
    for line in lines.by_ref().take_while(|l| !l.starts_with('#')) {
        assert_eq!(line.split('\t').count(), 12, "{line}");
    }
    assert!(text.contains("\nvm_hwm_kib\t"));
    assert!(text.contains("\npeak_tentative_tracks\t"));
}

const PAGE: u64 = PAGE_BYTES as u64;

/// The resident bytes of the pages `[start, start + len)` touches, read one page entry at a time
/// with this test's own arithmetic. `None` where the pagemap can't be read.
fn resident_by_hand(start: usize, len: usize) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open("/proc/self/pagemap").ok()?;
    let mut pages = 0u64;
    let mut at = start / PAGE_BYTES;
    while len > 0 && at * PAGE_BYTES < start + len {
        let mut entry = [0u8; 8];
        file.seek(SeekFrom::Start(at as u64 * 8)).ok()?;
        file.read_exact(&mut entry).ok()?;
        // Bit 63 is present and bit 62 is swapped: the top two bits of the last byte.
        if entry[7] >= 0x40 {
            pages += 1;
        }
        at += 1;
    }
    Some(pages * PAGE)
}

// REQ: OA-REG-070
#[test]
fn scale_resident_counts_exactly_the_touched_pages_and_both_sides_of_each_boundary() {
    // 40 MiB: past glibc's largest mmap threshold, so the pages start untouched. The kernel may
    // still back more of them than were touched (huge pages, a sandbox), so every range is held
    // to an independent page-by-page count, and to the exact page numbers where only the touched
    // pages are there.
    let pages = 10_240usize;
    let mut buf: Vec<u8> = Vec::with_capacity((pages + 1) * PAGE_BYTES);
    let base = buf.as_ptr() as usize;
    let offset = (PAGE_BYTES - base % PAGE_BYTES) % PAGE_BYTES;
    let start = base + offset;
    let spare = buf.spare_capacity_mut();
    for page in [0usize, 1, 7, 100, 5000] {
        spare[offset + page * PAGE_BYTES].write(1);
    }
    let map = Pagemap::default();
    // (start, length, resident pages when only the five touched pages are there)
    let ranges = [
        // Exactly 5 of the 10,240 pages, and none of an empty range.
        (start, pages * PAGE_BYTES, 5u64),
        (start, 0, 0),
        // A range ending on page 100's first byte leaves it out, one byte more takes it in.
        (start, 100 * PAGE_BYTES, 3),
        (start, 100 * PAGE_BYTES + 1, 4),
        // The last byte of page 0 sees page 0; pages 2 to 6 hold none, one byte more reaches 7.
        (start + PAGE_BYTES - 1, 1, 1),
        (start + 2 * PAGE_BYTES, 5 * PAGE_BYTES, 0),
        (start + 2 * PAGE_BYTES, 5 * PAGE_BYTES + 1, 1),
        // From the middle of page 0 to the middle of page 1 sees both.
        (start + PAGE_BYTES / 2, PAGE_BYTES, 2),
        // Untouched pages 8 to 99.
        (start + 8 * PAGE_BYTES, 92 * PAGE_BYTES, 0),
    ];
    let Some(all) = resident_by_hand(start, pages * PAGE_BYTES) else {
        return;
    };
    assert!(all >= 5 * PAGE, "the five touched pages are there: {all}");
    for (from, len, touched) in ranges {
        // The kernel can add pages between two reads: take a count that held still.
        let settled = (0..100).find_map(|_| {
            let before = resident_by_hand(from, len)?;
            let counted = map.resident_bytes(from, len);
            (resident_by_hand(from, len)? == before).then_some((counted, before))
        });
        let (counted, by_hand) = settled.expect("the page table holds still");
        assert_eq!(counted, by_hand, "{from:#x} + {len}");
        if all == 5 * PAGE {
            assert_eq!(counted, touched * PAGE, "{from:#x} + {len}");
        }
    }
}

// REQ: OA-REG-070

#[test]
fn scale_resident_spans_whole_pages_exactly_on_a_written_buffer() {
    // Written bytes are resident in any environment, so the page arithmetic is exact here.
    let pages = 64usize;
    let buf = vec![1u8; (pages + 2) * PAGE_BYTES];
    let base = buf.as_ptr() as usize;
    let start = base + (PAGE_BYTES - base % PAGE_BYTES) % PAGE_BYTES;
    let map = Pagemap::default();
    assert_eq!(map.resident_bytes(start, 0), 0);
    assert_eq!(map.resident_bytes(start, 1), PAGE);
    assert_eq!(map.resident_bytes(start + PAGE_BYTES - 1, 1), PAGE);
    assert_eq!(map.resident_bytes(start + PAGE_BYTES - 1, 2), 2 * PAGE);
    assert_eq!(map.resident_bytes(start + PAGE_BYTES, PAGE_BYTES), PAGE);
    assert_eq!(
        map.resident_bytes(start, pages * PAGE_BYTES),
        pages as u64 * PAGE
    );
    assert_eq!(
        map.resident_bytes(start, pages * PAGE_BYTES + 1),
        (pages as u64 + 1) * PAGE
    );
    assert_eq!(
        map.resident_bytes(start + 1, pages * PAGE_BYTES),
        (pages as u64 + 1) * PAGE
    );
}

// REQ: OA-REG-070

#[test]
fn scale_resident_counts_no_page_that_is_not_mapped() {
    // The first pages of the address space are never mapped (the kernel's minimum map address),
    // in any environment, so an absent page is observable without an allocation: none of them
    // may be counted, alone or in a range.
    let map = Pagemap::default();
    assert_eq!(map.resident_bytes(0, 1), 0);
    assert_eq!(map.resident_bytes(0, PAGE_BYTES), 0);
    assert_eq!(map.resident_bytes(0, 16 * PAGE_BYTES), 0);
    assert_eq!(map.resident_bytes(PAGE_BYTES, PAGE_BYTES + 1), 0);
    // A written page-sized buffer spans one page when aligned and two otherwise.
    let buf = vec![1u8; PAGE_BYTES];
    let start = buf.as_ptr() as usize;
    let spanned = if start % PAGE_BYTES == 0 { 1 } else { 2 };
    assert_eq!(map.resident_bytes(start, buf.len()), spanned * PAGE);
}

// REQ: OA-REG-070

#[test]
fn scale_resident_rows_read_a_full_vector_exactly_and_an_empty_one_as_zero() {
    // Every byte is written, so every page of the range is there with or without huge pages.
    let mut rows = Rows::default();
    let mut full: Vec<u8> = Vec::with_capacity(1 << 25);
    full.resize(1 << 25, 1);
    let first = full.as_ptr() as usize / PAGE_BYTES;
    let last = (full.as_ptr() as usize + (1 << 25) - 1) / PAGE_BYTES;
    rows.vec(RUNTIME, "full", &full);
    let empty: Vec<u64> = Vec::new();
    rows.vec(RUNTIME, "empty", &empty);
    let row = |name: &str| rows.rows().iter().find(|r| r.name == name).unwrap();
    assert_eq!(row("full").resident_bytes, (last - first + 1) as u64 * PAGE);
    assert_eq!(row("full").reserved_bytes, 1 << 25);
    assert_eq!(row("empty").resident_bytes, 0);
    assert_eq!(row("empty").reserved_bytes, 0);
}

// REQ: OA-REG-070

#[test]
fn scale_resident_status_reads_the_process_fields() {
    let rss = status_kib("VmRSS");
    assert!(rss > 0);
    assert!(status_kib("VmHWM") >= rss);
    assert!(status_kib("RssAnon") > 0);
    assert_eq!(status_kib("NoSuchField"), 0);
}

// REQ: OA-REG-070

#[test]
fn scale_memory_report_names_the_stages_the_step_copy_and_msaw_skips() {
    let (_, report) = frames_of(&small(false, true), true);
    let report = report.unwrap();
    let labels: Vec<&str> = report.stages.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "after the runtime is built",
            "after the first frame",
            "end of warm-up",
            "peak frame",
            "end of run"
        ]
    );
    assert!(report.stages.iter().all(|s| s.vm_rss_kib > 0));
    assert!(report.stages.iter().all(|s| s.vm_hwm_kib >= s.vm_rss_kib));
    assert!((1..=18).contains(&report.peak_frame));
    let clone = report.clone_probe.as_ref().unwrap();
    assert!(clone.len_bytes > 0);
    assert!(clone.len_bytes <= clone.reserved_bytes);
    assert!(clone.vm_rss_kib_after_clone > 0);
    assert_eq!(clone.rows.len(), 12);
    for pair in clone.rows.windows(2) {
        assert!(pair[0].resident_bytes >= pair[1].resident_bytes);
    }
    assert!(report.resident_listed_bytes() > 0);
    // MSAW was on: its skip counters are reported; they are absent without it.
    let (sum, largest, longest) = report.msaw_skips.unwrap();
    assert!(largest <= sum);
    assert!(longest <= 4096);
    let text = report.to_tsv();
    assert!(text.contains("\nmsaw_skips_dropped_summed_over_frames\t"));
    assert!(text.contains("\nclone_listed_len_bytes\t"));
    assert!(text.contains("\n# rss by stage"));
    let (_, plain) = frames_of(&small(false, false), true);
    assert!(plain.unwrap().msaw_skips.is_none());
}

// REQ: OA-REG-070

#[test]
fn scale_resident_entry_bits_present_and_swapped_each_count_alone() {
    use oa_regional_session::scale_resident::entry_is_resident;
    assert!(!entry_is_resident(0));
    assert!(entry_is_resident(1 << 63));
    assert!(entry_is_resident(1 << 62));
    assert!(entry_is_resident((1 << 63) | (1 << 62)));
    // The bits either side of the two, and the frame-number bits, do not count.
    assert!(!entry_is_resident(1 << 61));
    assert!(!entry_is_resident((1 << 55) | (1 << 61)));
    assert!(!entry_is_resident(0x007f_ffff_ffff_ffff));
    assert!(entry_is_resident(u64::MAX));
    assert!(entry_is_resident((1 << 62) | 0x007f_ffff_ffff_ffff));
}

// REQ: OA-REG-070

#[test]
fn scale_resident_empty_range_counts_nothing_even_inside_a_written_page() {
    let buf = vec![1u8; 4 * PAGE_BYTES];
    let start = buf.as_ptr() as usize + 5;
    let map = Pagemap::default();
    assert_eq!(map.resident_bytes(start, 0), 0);
    assert_eq!(map.resident_bytes(start, 1), PAGE);
    assert_eq!(map.resident_bytes(0, 0), 0);
    assert_eq!(map.resident_bytes(usize::MAX, 2), 0);
}

// REQ: OA-REG-070

#[test]
fn scale_memory_a_one_frame_run_still_walks_the_airspace_model_and_names_frame_one_the_peak() {
    let mut config = small(false, false);
    config.seconds = 1;
    config.warmup_s = 0;
    let (frames, report) = frames_of(&config, true);
    let report = report.unwrap();
    assert_eq!(frames.len(), report.frames_sampled as usize);
    assert!(report.frames_sampled >= 1);
    assert!(!report.model_runtime.is_empty());
    assert!(!report.model_replay.is_empty());
    let sum: u64 = report.model_runtime.iter().map(|(_, b)| b.reserved).sum();
    assert!(sum > 0);
    if report.frames_sampled == 1 {
        assert_eq!(report.peak_frame, 1);
    }
    assert!((1..=report.frames_sampled).contains(&report.peak_frame));
}

// REQ: OA-REG-070

#[test]
fn scale_resident_reads_ranges_that_span_several_chunks_and_refuses_a_range_past_the_cap() {
    // 1,100 pages: two full chunks of 512 and a part chunk of 76. Written bytes are resident.
    let pages = 1_100usize;
    let buf = vec![1u8; (pages + 1) * PAGE_BYTES];
    let base = buf.as_ptr() as usize;
    let start = base + (PAGE_BYTES - base % PAGE_BYTES) % PAGE_BYTES;
    let map = Pagemap::default();
    assert_eq!(
        map.resident_bytes(start, pages * PAGE_BYTES),
        pages as u64 * PAGE
    );
    assert_eq!(map.resident_bytes(start, 512 * PAGE_BYTES), 512 * PAGE);
    assert_eq!(map.resident_bytes(start, 512 * PAGE_BYTES + 1), 513 * PAGE);
    assert_eq!(
        map.resident_bytes(start + 511 * PAGE_BYTES, 2 * PAGE_BYTES),
        2 * PAGE
    );
    assert_eq!(
        map.resident_bytes(start + 1_024 * PAGE_BYTES, 76 * PAGE_BYTES),
        76 * PAGE
    );
    // A range of more than 2^24 pages is refused with zero, however it is placed, without reading.
    assert_eq!(
        map.resident_bytes(start, (1usize << 24) * PAGE_BYTES + 1),
        0
    );
}

// REQ: OA-REG-070

#[test]
fn scale_resident_cap_accepts_exactly_the_cap_and_refuses_one_page_more() {
    let buf = vec![1u8; 40 * PAGE_BYTES];
    let base = buf.as_ptr() as usize;
    let start = base + (PAGE_BYTES - base % PAGE_BYTES) % PAGE_BYTES;
    let map = Pagemap::default();
    assert_eq!(
        map.resident_bytes_capped(start, 10 * PAGE_BYTES, 10),
        10 * PAGE
    );
    assert_eq!(map.resident_bytes_capped(start, 10 * PAGE_BYTES + 1, 10), 0);
    assert_eq!(map.resident_bytes_capped(start, 11 * PAGE_BYTES, 10), 0);
    assert_eq!(map.resident_bytes_capped(start, PAGE_BYTES, 1), PAGE);
    // The default cap is 2^24 pages.
    assert_eq!(map.resident_bytes(start, 10 * PAGE_BYTES), 10 * PAGE);
}

// REQ: OA-REG-070

#[test]
fn rows_list_each_buffer_by_address_and_estimate_hash_tables_from_their_capacity() {
    let mut rows = Rows::default();
    let a: Vec<u64> = Vec::with_capacity(1024);
    rows.vec(RUNTIME, "a", &a);
    let spans = rows.spans();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].addr, a.as_ptr() as usize);
    assert_eq!(spans[0].bytes, 1024 * 8);
    let mut map: std::collections::HashMap<u32, Vec<u8>> = std::collections::HashMap::new();
    for k in 0..100u32 {
        map.insert(k, vec![0u8; 16]);
    }
    rows.map_vecs(RUNTIME, "m", &map);
    let table = rows.rows().iter().find(|r| r.name == "m (table)").unwrap();
    // Buckets are a power of two holding the capacity at 7/8 load; the entry is the pair and a
    // control byte.
    let buckets = table.reserved_bytes / table.elem_bytes as u64;
    assert!(buckets.is_power_of_two() && buckets * 7 / 8 >= map.capacity() as u64);
    assert_eq!(table.used_bytes, 100 * table.elem_bytes as u64);
    let values = rows.rows().iter().find(|r| r.name == "m (values)").unwrap();
    assert_eq!(values.reserved_bytes, 100 * 16);
    // Without `deep` the value buffers are summed, not listed.
    assert_eq!(rows.spans().len(), 1);
}
