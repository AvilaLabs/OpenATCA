//! The arithmetic of the scale memory report on fixed inputs: how a sample merges into the kept
//! rows, the clone's totals, the refusal-text sizes and the report's totals and MiB columns.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::scale_memory::{
    clone_totals, merge_row, Bytes, CloneProbe, MemRow, MemoryReport, FRAME, RUNTIME,
};

/// A row of `holder` and `name` with capacity, element bytes, reserved bytes, used bytes, length
/// and resident bytes.
fn row(holder: &'static str, name: &str, sizes: [u64; 6]) -> MemRow {
    let [capacity, elem, reserved, used, len, resident] = sizes;
    MemRow {
        holder,
        name: name.to_string(),
        columns: 1,
        elem_bytes: elem as usize,
        capacity: Some(capacity as usize),
        reserved_bytes: reserved,
        used_bytes: used,
        peak_used_bytes: used,
        len_bytes: len,
        resident_bytes: resident,
        note: "",
    }
}

// REQ: OA-REG-070

#[test]
fn scale_merge_row_keeps_the_largest_and_takes_resident_only_at_the_peak() {
    let mut kept = Vec::new();
    // First sight away from the peak: no resident bytes; at the peak: the sampled ones.
    merge_row(
        &mut kept,
        row(RUNTIME, "a", [4, 25, 100, 10, 20, 500]),
        false,
    );
    merge_row(
        &mut kept,
        row(RUNTIME, "b", [4, 25, 100, 10, 20, 500]),
        true,
    );
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].resident_bytes, 0);
    assert_eq!(kept[1].resident_bytes, 500);
    assert_eq!(kept[0].peak_used_bytes, 10);
    assert_eq!(kept[0].reserved_bytes, 100);
    // The same name under the other holder is another row.
    merge_row(&mut kept, row(FRAME, "a", [4, 25, 100, 10, 20, 0]), false);
    assert_eq!(kept.len(), 3);

    // A later sample, not the peak: smaller use, longer length, equal reservation. The peak use
    // and the resident bytes stay, the use now and the length move, the reservation does not.
    merge_row(
        &mut kept,
        row(RUNTIME, "b", [8, 12, 100, 6, 30, 900]),
        false,
    );
    let b = &kept[1];
    assert_eq!(b.peak_used_bytes, 10);
    assert_eq!(b.used_bytes, 6);
    assert_eq!(b.len_bytes, 30);
    assert_eq!(b.resident_bytes, 500);
    assert_eq!(
        (b.reserved_bytes, b.capacity, b.elem_bytes),
        (100, Some(4), 25)
    );

    // At the peak: the resident bytes are replaced; a shorter length does not lower the longest.
    merge_row(&mut kept, row(RUNTIME, "b", [8, 12, 100, 11, 5, 900]), true);
    let b = &kept[1];
    assert_eq!(b.peak_used_bytes, 11);
    assert_eq!(b.used_bytes, 11);
    assert_eq!(b.len_bytes, 30);
    assert_eq!(b.resident_bytes, 900);
    assert_eq!(
        (b.reserved_bytes, b.capacity, b.elem_bytes),
        (100, Some(4), 25)
    );

    // One byte more reserved takes the reservation, its capacity and its element size.
    merge_row(
        &mut kept,
        row(RUNTIME, "b", [8, 12, 101, 11, 5, 900]),
        false,
    );
    let b = &kept[1];
    assert_eq!(
        (b.reserved_bytes, b.capacity, b.elem_bytes),
        (101, Some(8), 12)
    );
    assert_eq!(kept.len(), 3);
}

// REQ: OA-REG-070

#[test]
fn scale_clone_totals_add_the_models_and_every_row() {
    let models = [
        Bytes {
            reserved: 1000,
            used: 300,
        },
        Bytes {
            reserved: 20,
            used: 5,
        },
    ];
    let rows = [
        row(RUNTIME, "a", [1, 1, 7, 0, 3, 100]),
        row(RUNTIME, "b", [1, 1, 11, 0, 4, 200]),
    ];
    assert_eq!(clone_totals(&models, &rows), (1038, 312, 300));
    assert_eq!(clone_totals(&models, &rows[..1]), (1027, 308, 100));
    assert_eq!(clone_totals(&models, &[]), (1020, 305, 0));
    assert_eq!(clone_totals(&[], &rows), (18, 7, 300));
}

const MIB: u64 = 1024 * 1024;

fn report(peak_rss_kib: u64, clone: Option<CloneProbe>) -> MemoryReport {
    MemoryReport {
        rows: vec![
            row(RUNTIME, "r1", [1, 1, MIB, 0, 0, 2 * MIB]),
            row(RUNTIME, "r2", [1, 1, MIB / 2, 0, 0, 0]),
            row(FRAME, "f1", [1, 1, 3 * MIB, 0, MIB / 4, MIB]),
        ],
        model_runtime: Vec::new(),
        model_replay: Vec::new(),
        peak_tentative_tracks: 3,
        tentative_by_frame: vec![1, 3, 3, 0, 2, 0],
        peak_tracks: 5,
        frames_sampled: 7,
        peak_rss_kib,
        stages: Vec::new(),
        peak_frame: 2,
        clone_probe: clone,
        msaw_skips: None,
    }
}

fn probe() -> CloneProbe {
    CloneProbe {
        reserved_bytes: 3 * MIB,
        len_bytes: MIB / 2,
        resident_bytes: MIB,
        vm_rss_kib_before: 100,
        vm_rss_kib_after_clone: 200,
        vm_rss_kib_after_drop: 150,
        rows: Vec::new(),
    }
}

fn line<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find(|l| l.starts_with(key))
        .expect("the report has the line")
}

// REQ: OA-REG-070

#[test]
fn scale_report_totals_and_mib_columns_are_exact() {
    let r = report(10 * 1024, Some(probe()));
    assert_eq!(r.resident_listed_bytes(), 3 * MIB);
    let text = r.to_tsv();
    // Only the runtime's rows count as runtime, only the frame's as frame.
    assert_eq!(
        line(&text, "reserved_bytes_listed_runtime"),
        "reserved_bytes_listed_runtime\t1572864\t1.500 MiB"
    );
    assert_eq!(
        line(&text, "reserved_bytes_listed_frame"),
        "reserved_bytes_listed_frame\t3145728\t3.000 MiB"
    );
    assert_eq!(
        line(&text, "resident_bytes_listed_at_peak_frame"),
        "resident_bytes_listed_at_peak_frame\t3145728\t3.000 MiB"
    );
    assert_eq!(line(&text, "vm_hwm_kib"), "vm_hwm_kib\t10240\t10.000 MiB");
    // 10 MiB - 3 MiB listed - 1 MiB the clone's.
    assert_eq!(
        line(&text, "unattributed_bytes"),
        "unattributed_bytes (vm_hwm - resident listed - clone resident)\t6291456\t6.000 MiB"
    );
    assert_eq!(
        line(&text, "clone_listed_len_bytes"),
        "clone_listed_len_bytes\t524288\t0.500 MiB"
    );
    assert_eq!(
        line(&text, "r2\t"),
        "r2\truntime\t1\t1\t1\t524288\t0.500\t0\t0.000\t0\t0.000\t"
    );
    assert_eq!(
        line(&text, "peak_tentative_tracks"),
        "peak_tentative_tracks\t3"
    );
    assert_eq!(
        line(&text, "tentative_first_frame_at_peak"),
        "tentative_first_frame_at_peak\t2"
    );
    assert_eq!(
        line(&text, "tentative_last_frame\t"),
        "tentative_last_frame\t0"
    );
    assert_eq!(
        line(&text, "tentative_frames_nonzero"),
        "tentative_frames_nonzero\t4"
    );
    assert_eq!(
        line(&text, "tentative_last_frame_nonzero"),
        "tentative_last_frame_nonzero\t5"
    );
}

// REQ: OA-REG-070

#[test]
fn scale_report_unattributed_bytes_can_be_negative_and_a_missing_clone_counts_zero() {
    // 1 MiB - 3 MiB - 1 MiB.
    let text = report(1024, Some(probe())).to_tsv();
    assert_eq!(
        line(&text, "unattributed_bytes"),
        "unattributed_bytes (vm_hwm - resident listed - clone resident)\t-3145728\t-3.000 MiB"
    );
    // 10 MiB - 3 MiB, no clone.
    let text = report(10 * 1024, None).to_tsv();
    assert_eq!(
        line(&text, "unattributed_bytes"),
        "unattributed_bytes (vm_hwm - resident listed - clone resident)\t7340032\t7.000 MiB"
    );
    assert!(text.contains("clone not measured\n"));
}

use oa_regional_session::scale_memory::{model_tables, model_total, peak_frame_after, Rows};

// REQ: OA-REG-070

#[test]
fn scale_peak_frame_is_the_one_number_after_the_frames_sampled_and_ties_take_the_later() {
    assert_eq!(peak_frame_after(0, 100, None), Some(1));
    assert_eq!(peak_frame_after(0, 0, None), Some(1));
    assert_eq!(peak_frame_after(4, 100, Some(100)), Some(5));
    assert_eq!(peak_frame_after(4, 101, Some(100)), Some(5));
    assert_eq!(peak_frame_after(4, 99, Some(100)), None);
    assert_eq!(peak_frame_after(9, 7, Some(0)), Some(10));
}

fn buf(
    elem: usize,
    cap: usize,
    used: usize,
    len: usize,
    resident: u64,
) -> oa_regional_session::scale_memory::Buf {
    oa_regional_session::scale_memory::Buf {
        elem_bytes: elem,
        capacity: cap,
        used,
        len,
        resident,
    }
}

// REQ: OA-REG-070

#[test]
fn scale_rows_add_groups_buffers_of_one_name_and_marks_unequal_capacities() {
    let mut rows = Rows::default();
    rows.add(RUNTIME, "g", buf(4, 10, 3, 3, 4096));
    rows.add(RUNTIME, "g", buf(8, 10, 5, 6, 8192));
    let g = &rows.rows()[0];
    assert_eq!(rows.rows().len(), 1);
    assert_eq!(g.columns, 2);
    assert_eq!(g.elem_bytes, 12);
    assert_eq!(g.capacity, Some(10));
    assert_eq!(g.reserved_bytes, 40 + 80);
    assert_eq!(g.used_bytes, 12 + 40);
    assert_eq!(g.peak_used_bytes, 52);
    assert_eq!(g.len_bytes, 12 + 48);
    assert_eq!(g.resident_bytes, 12288);
    // A third buffer of another capacity makes the group's capacity mixed; the same capacity
    // after that does not bring it back.
    rows.add(RUNTIME, "g", buf(1, 11, 0, 0, 0));
    assert_eq!(rows.rows()[0].capacity, None);
    rows.add(RUNTIME, "g", buf(1, 10, 0, 0, 0));
    assert_eq!(rows.rows()[0].capacity, None);
    assert_eq!(rows.rows()[0].columns, 4);
    // The same name under another holder is another row, as is another name.
    rows.add(FRAME, "g", buf(1, 1, 1, 1, 0));
    rows.add(RUNTIME, "h", buf(1, 1, 1, 1, 0));
    assert_eq!(rows.rows().len(), 3);
}

// REQ: OA-REG-070

#[test]
fn scale_rows_raise_lifts_use_only_for_a_one_buffer_row_and_never_lowers_it() {
    let mut rows = Rows::default();
    rows.add(RUNTIME, "one", buf(8, 100, 2, 2, 0));
    rows.add(RUNTIME, "two", buf(8, 100, 2, 2, 0));
    rows.add(RUNTIME, "two", buf(8, 100, 2, 2, 0));
    rows.add(FRAME, "one", buf(8, 100, 2, 2, 0));
    rows.raise(RUNTIME, "one", 5);
    assert_eq!(rows.rows()[0].used_bytes, 40);
    assert_eq!(rows.rows()[0].peak_used_bytes, 40);
    // Not lowered by a smaller count.
    rows.raise(RUNTIME, "one", 1);
    assert_eq!(rows.rows()[0].used_bytes, 40);
    // A two-column row, another holder's row and a missing name are untouched.
    rows.raise(RUNTIME, "two", 50);
    rows.raise(RUNTIME, "none", 50);
    assert_eq!(rows.rows()[1].used_bytes, 32);
    assert_eq!(rows.rows()[2].used_bytes, 16);
}

// REQ: OA-REG-070

#[test]
fn scale_rows_fixed_note_string_and_counted_record_exact_sizes() {
    let mut rows = Rows::default();
    let value = [7u32; 6];
    rows.fixed(RUNTIME, "fixed", &value);
    rows.note(RUNTIME, "fixed", "a note");
    rows.note(FRAME, "fixed", "not this one");
    rows.note(RUNTIME, "missing", "nor this");
    let mut small = String::with_capacity(100);
    small.push_str("abc");
    rows.string(RUNTIME, "small", &small);
    let mut big = String::with_capacity(8192);
    big.push_str(&"x".repeat(8192));
    rows.string(RUNTIME, "big", &big);
    rows.counted(
        RUNTIME,
        "counted",
        oa_regional_session::scale_memory::Bytes {
            reserved: 90,
            used: 30,
        },
    );
    let get = |n: &str| rows.rows().iter().find(|r| r.name == n).unwrap().clone();
    let f = get("fixed");
    assert_eq!((f.columns, f.elem_bytes, f.capacity), (1, 24, Some(1)));
    assert_eq!((f.reserved_bytes, f.used_bytes, f.len_bytes), (24, 24, 24));
    assert_eq!(f.note, "a note");
    let s = get("small");
    assert_eq!(
        (s.elem_bytes, s.reserved_bytes, s.used_bytes),
        (1, small.capacity() as u64, 3)
    );
    assert_eq!(s.resident_bytes, 0);
    // A string of a page or more has its pages read; the page threshold is exact.
    let b = get("big");
    assert_eq!(b.reserved_bytes, big.capacity() as u64);
    assert!(b.resident_bytes >= 2 * 4096);
    let mut edge = String::with_capacity(4096);
    edge.push_str(&"y".repeat(4096));
    let mut under = String::with_capacity(4095);
    under.push_str(&"z".repeat(4095));
    let mut rows = Rows::default();
    rows.string(RUNTIME, "edge", &edge);
    rows.string(RUNTIME, "under", &under);
    assert!(edge.capacity() >= 4096);
    assert!(rows.rows()[0].resident_bytes >= 4096);
    if under.capacity() < 4096 {
        assert_eq!(rows.rows()[1].resident_bytes, 0);
    }
    let c = get("counted");
    assert_eq!((c.reserved_bytes, c.used_bytes, c.len_bytes), (90, 30, 30));
    assert_eq!(c.note, "resident bytes not read");
    assert_eq!(c.resident_bytes, 0);
}

// REQ: OA-REG-070

#[test]
fn scale_model_tables_pin_every_table_name_and_the_bytes_of_every_buffer_kind() {
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    let names: Vec<&str> = model_tables(&model).iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        [
            "meta and cycle text",
            "strings",
            "points",
            "vertices",
            "boundaries",
            "segments",
            "airways",
            "airway legs",
            "procedures",
            "procedure routes",
            "procedure legs",
            "preferred routes",
            "preferred route segments",
            "minimum off-route altitudes",
            "unresolved",
            "disagreements",
        ]
    );
    let tables = model_tables(&model);
    let by = |n: &str| tables.iter().find(|(name, _)| *name == n).unwrap().1;
    assert_eq!((by("strings").reserved, by("strings").used), (48, 32));
    assert_eq!((by("points").reserved, by("points").used), (360, 122));
    let total = model_total(&tables);
    assert_eq!((total.reserved, total.used), (412, 158));

    // A copy of the same model holds exactly what it uses.
    let copy = model.clone();
    let copied = model_tables(&copy);
    assert_eq!(model_total(&copied).reserved, 158);

    // Each kind of buffer, set to a known capacity and length, adds exactly its bytes: a string,
    // a vector of 4-byte and of 1-byte elements, and a bit set's 8-byte words.
    let mut m = model;
    m.meta.artcc = String::with_capacity(20);
    m.meta.artcc.push_str("ZAU");
    m.cycle_override = Some({
        let mut s = String::with_capacity(10);
        s.push_str("12345");
        s
    });
    let old_lat = (m.points.lat.capacity() as u64, m.points.lat.len() as u64);
    let old_kind = (m.points.kind.capacity() as u64, m.points.kind.len() as u64);
    let old_bits = (
        m.points.src_nasr.words.capacity() as u64,
        m.points.src_nasr.words.len() as u64,
    );
    m.points.lat = Vec::with_capacity(6);
    m.points.lat.extend([1, 2]);
    m.points.kind = Vec::with_capacity(10);
    m.points.kind.extend([1u8, 2, 3, 4]);
    m.points.src_nasr.words = Vec::with_capacity(5);
    m.points.src_nasr.words.extend([1u64, 2, 3]);
    let tables = model_tables(&m);
    let by = |n: &str| tables.iter().find(|(name, _)| *name == n).unwrap().1;
    let meta = by("meta and cycle text");
    assert_eq!(meta.reserved, 20 + 10);
    assert_eq!(meta.used, 3 + 5);
    let points = by("points");
    assert_eq!(
        points.reserved,
        360 - old_lat.0 * 4 + 6 * 4 - old_kind.0 + 10 - old_bits.0 * 8 + 5 * 8
    );
    assert_eq!(
        points.used,
        122 - old_lat.1 * 4 + 2 * 4 - old_kind.1 + 4 - old_bits.1 * 8 + 3 * 8
    );
    let total = model_total(&tables);
    assert_eq!(
        total.reserved,
        meta.reserved + by("strings").reserved + points.reserved
    );
    assert_eq!(total.used, meta.used + by("strings").used + points.used);
}

// REQ: OA-REG-070

#[test]
fn scale_model_total_adds_reserved_and_used_separately() {
    use oa_regional_session::scale_memory::Bytes;
    let t = [
        (
            "a",
            Bytes {
                reserved: 3,
                used: 2,
            },
        ),
        (
            "b",
            Bytes {
                reserved: 4,
                used: 5,
            },
        ),
        (
            "c",
            Bytes {
                reserved: 10,
                used: 1,
            },
        ),
    ];
    let total = model_total(&t);
    assert_eq!((total.reserved, total.used), (17, 8));
    assert_eq!(model_total(&[]), Bytes::default());
}

// REQ: OA-REG-070

#[test]
fn scale_tentative_summary_finds_the_first_peak_the_last_count_and_the_last_nonzero_frame() {
    use oa_regional_session::scale_memory::tentative_summary;
    assert_eq!(tentative_summary(&[]), (0, 0, 0, 0));
    assert_eq!(tentative_summary(&[0, 0]), (1, 0, 0, 0));
    assert_eq!(tentative_summary(&[5]), (1, 5, 1, 1));
    assert_eq!(tentative_summary(&[1, 3, 3, 0, 2, 0]), (2, 0, 4, 5));
    assert_eq!(tentative_summary(&[0, 0, 4, 9]), (4, 9, 2, 4));
    assert_eq!(tentative_summary(&[7, 2, 7]), (1, 7, 3, 3));
}

// REQ: OA-REG-070

#[test]
fn scale_rows_raise_matches_holder_name_and_one_column_together_not_any_of_them() {
    let mut rows = Rows::default();
    // First in order: a one-column row of the same holder under another name, then the same name
    // under the other holder, then the target. Only the target may move.
    rows.add(RUNTIME, "other", buf(8, 100, 1, 1, 0));
    rows.add(FRAME, "target", buf(8, 100, 1, 1, 0));
    rows.add(RUNTIME, "target", buf(8, 100, 1, 1, 0));
    rows.raise(RUNTIME, "target", 9);
    assert_eq!(rows.rows()[0].used_bytes, 8);
    assert_eq!(rows.rows()[1].used_bytes, 8);
    assert_eq!(rows.rows()[2].used_bytes, 72);
    assert_eq!(rows.rows()[2].peak_used_bytes, 72);
    assert_eq!(rows.rows()[0].peak_used_bytes, 8);
}
