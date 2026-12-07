//! The start-time memory check of the fusion (OA-REG-098): which pages `fusion_prefault` writes.
//! Exact counts from hand-worked cases of `touch_spare`, then the figures of one fusion.
//! Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::types::DEFAULT_CONFIG;

fn touched<T>(v: &mut Vec<T>) -> (usize, usize) {
    let mut acc = (0, 0);
    touch_spare(v, &mut acc);
    acc
}

// A write for every 4 KiB page of the spare room, and one more for the last slot when the stride
// stepped over it. Spare of 1,997 eight-byte slots: a slot every 512, so 0, 512, 1,024 and 1,536,
// and the last (1,996) is not one of them.
// REQ: OA-REG-098
#[test]
fn one_write_a_page_and_one_for_the_last_slot_when_it_is_skipped() {
    let mut v: Vec<u64> = Vec::with_capacity(2000);
    assert_eq!(v.capacity(), 2000);
    v.extend([1, 2, 3]);
    assert_eq!(touched(&mut v), (1997 * 8, 5));
    assert_eq!((v.len(), v.as_slice()), (3, &[1u64, 2, 3][..]));
    // Spare of 513: slots 0 and 512, and 512 is the last, so no more.
    let mut v: Vec<u64> = Vec::with_capacity(513);
    assert_eq!(v.capacity(), 513);
    assert_eq!(touched(&mut v), (513 * 8, 2));
    // Spare of 512 is one page: slot 0, and the last (511) is skipped.
    let mut v: Vec<u64> = Vec::with_capacity(512);
    assert_eq!(touched(&mut v), (512 * 8, 2));
    // Spare of 1: the one slot, which is also the last.
    let mut v: Vec<u64> = Vec::with_capacity(1);
    assert_eq!(touched(&mut v), (8, 1));
}

// A slot wider than a page is a stride of one slot; of half a page, two.
// REQ: OA-REG-098
#[test]
fn a_wide_slot_steps_one_at_a_time_and_a_half_page_slot_by_two() {
    let mut v: Vec<[u8; 8192]> = Vec::with_capacity(3);
    assert_eq!(touched(&mut v), (3 * 8192, 3));
    let mut v: Vec<[u8; 4096]> = Vec::with_capacity(3);
    assert_eq!(touched(&mut v), (3 * 4096, 3));
    // 2,048 bytes: slots 0, 2 and 4 of five, the last of them being 4.
    let mut v: Vec<[u8; 2048]> = Vec::with_capacity(5);
    assert_eq!(v.capacity(), 5);
    assert_eq!(touched(&mut v), (5 * 2048, 3));
    // Of four: slots 0 and 2, and the last (3) is skipped.
    let mut v: Vec<[u8; 2048]> = Vec::with_capacity(4);
    assert_eq!(touched(&mut v), (4 * 2048, 3));
}

// Nothing is written, and nothing added, for a table with no spare room or with slots of no size;
// what the counters held before is kept and added to.
// REQ: OA-REG-098
#[test]
fn no_spare_room_and_no_size_add_nothing_and_counts_accumulate() {
    let mut acc = (7, 9);
    let mut full: Vec<u64> = Vec::with_capacity(4);
    full.extend([1, 2, 3, 4]);
    touch_spare(&mut full, &mut acc);
    assert_eq!(acc, (7, 9));
    let mut none: Vec<u64> = Vec::new();
    touch_spare(&mut none, &mut acc);
    assert_eq!(acc, (7, 9));
    let mut zero: Vec<()> = Vec::new();
    touch_spare(&mut zero, &mut acc);
    assert_eq!(acc, (7, 9));
    let mut v: Vec<u64> = Vec::with_capacity(513);
    touch_spare(&mut v, &mut acc);
    assert_eq!(acc, (7 + 513 * 8, 9 + 2));
}

// The fusion over one site: the tables it reserves by capacity alone are written, the same pages
// on a second call (the capacities are not changed).
// REQ: OA-REG-098
#[test]
fn the_fusion_writes_the_pages_of_its_capacity_tables_once() {
    let site = RadarSite {
        lat_deg: 41.976_940_27,
        lon_deg: -87.908_149_72,
        height_m: 207.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 4_800_000_000,
        epoch_ns: 0,
        sensor: 1,
    };
    let sites = [site];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    let (bytes, writes) = fusion_prefault(&mut f);
    assert_eq!(fusion_prefault(&mut f), (bytes, writes));
    assert!(writes >= bytes / 4096, "{writes} {bytes}");
    // The queues and buffers of the fusion and the tracker's log of ended tracks, which the
    // fusion's owned bytes leave out.
    assert_eq!((bytes, writes), (53_313_536, 13_123));
}
