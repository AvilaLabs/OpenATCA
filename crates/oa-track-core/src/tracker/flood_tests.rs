//! The pools and token buckets of the sources (OA-TRK-450): what a source may take of the table,
//! and what leaves its pool.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::flood::{CONFIRM_BURST, CONFIRM_RATE_PER_S};
use crate::types::{output_new, DEFAULT_CONFIG, M_CORROBORATED};

const S: i64 = 1_000_000_000;

fn config(max_tracks: usize) -> TrackerConfig {
    TrackerConfig {
        max_tracks,
        out_capacity: 1 << 12,
        log_capacity: 64,
        init_m: 2,
        init_n: 3,
        init_confirm_window_icao_ns: 1,
        ..DEFAULT_CONFIG
    }
}

/// A report of `addr` from `sensor` at `t_s` seconds, `k` metres-ish apart in longitude so the
/// addresses are not on one spot, with no flag: nothing backs it.
fn report(addr: u32, sensor: u16, t_s: f64) -> Measurement {
    Measurement {
        toa_ns: 1_000 * S + (t_s * S as f64) as i64,
        pos_cov_m2: [100.0, 0.0, 100.0],
        lon_e7: (addr & 0xFFFF) as i32 * 1_000,
        addr,
        sensor,
        ..blank_measurement()
    }
}

fn backed(m: Measurement) -> Measurement {
    Measurement {
        flags: m.flags | M_CORROBORATED,
        ..m
    }
}

/// A time after the first 120 s of a tracker's life, in seconds past the base of [`report`].
const LATE: f64 = 130.0;

/// Takes the tracker's first report (backed, so it is in no pool) at the base time, which starts the
/// clock of the start-up window, so that reports at [`LATE`] and after meet the buckets.
fn past_the_start(t: &mut Tracker) {
    offer(t, &backed(report(0x7F0000, 9, 0.0)));
}

fn offer(t: &mut Tracker, m: &Measurement) {
    let mut out = output_new(1 << 12);
    tracker_update(t, m, &mut out);
}

// Derivation: a table of 256 gives a pool of 128 (the floor, over a quarter). 128 lone
// addresses of one source are taken tentative; the 129th is refused and counted as a pool refusal,
// not a full table (128 slots are free); a backed one takes a place outside the pool; another
// source has a pool of its own.
// REQ: OA-TRK-450
#[test]
fn a_source_holds_a_quarter_of_the_table_in_uncorroborated_tentative_tracks_and_no_more() {
    let mut t = tracker_new(&config(256)).unwrap();
    past_the_start(&mut t);
    for k in 0..128 {
        offer(&mut t, &report(0x100000 + k, 1, LATE));
    }
    assert_eq!(tracker_source_pool(&t, 1), 128);
    assert_eq!((t.stats.started, t.stats.pool_refused), (129, 0));
    offer(&mut t, &report(0x101000, 1, LATE));
    assert_eq!((t.stats.started, t.stats.pool_refused), (129, 1));
    assert_eq!(t.stats.capacity_refused, 0);
    assert!(!tracker_has_key(&t, 0x101000));
    // A backed report is in no pool.
    offer(&mut t, &backed(report(0x100101, 1, LATE)));
    assert_eq!((t.stats.started, tracker_source_pool(&t, 1)), (130, 128));
    // Another source's pool is its own.
    for k in 0..64 {
        offer(&mut t, &report(0x200000 + k, 2, LATE));
    }
    assert_eq!((tracker_source_pool(&t, 2), t.stats.pool_refused), (64, 1));
    // Nothing was ended for any of them (the one track ended is the priming report, 130 s old).
    assert_eq!(t.stats.ended.iter().sum::<u64>(), 1);
}

// A full table is still a full table, counted as before: with every slot taken by backed tracks,
// an uncorroborated newcomer is a capacity refusal, not a pool refusal.
// REQ: OA-TRK-450
#[test]
fn a_full_table_is_counted_as_a_full_table_not_as_a_pool() {
    let mut t = tracker_new(&config(8)).unwrap();
    for k in 0..8 {
        offer(&mut t, &backed(report(0x100000 + k, 1, 0.0)));
    }
    offer(&mut t, &report(0x100009, 1, 0.0));
    assert_eq!((t.stats.capacity_refused, t.stats.pool_refused), (1, 0));
    offer(&mut t, &backed(report(0x10000A, 1, 0.0)));
    assert_eq!((t.stats.capacity_refused, t.stats.pool_refused), (2, 0));
}

// The second report confirms an uncorroborated track with a token of its source and takes it out
// of the pool, so the pool has room for the next newcomer.
// REQ: OA-TRK-450
#[test]
fn a_confirmed_track_leaves_the_pool_and_makes_room_for_the_next_newcomer() {
    let mut t = tracker_new(&config(256)).unwrap();
    past_the_start(&mut t);
    for k in 0..128 {
        offer(&mut t, &report(0x100000 + k, 1, LATE));
    }
    offer(&mut t, &report(0x101000, 1, LATE));
    assert_eq!(t.stats.pool_refused, 1);
    offer(&mut t, &report(0x100000, 1, LATE + 1.0));
    assert!(tracker_is_confirmed(&t, 0x100000));
    assert_eq!((t.stats.confirmed, tracker_source_pool(&t, 1)), (1, 127));
    offer(&mut t, &report(0x101000, 1, LATE + 1.0));
    assert!(tracker_has_key(&t, 0x101000));
    assert_eq!((t.stats.pool_refused, tracker_source_pool(&t, 1)), (1, 128));
}

// Derivation: a table of 1,024 has a pool of 256, so 129 addresses with two reports each at one
// instant need 129 tokens and the bucket holds 128: the first 128 confirm and the 129th is held
// tentative, counted once however many reports it has. 31.25 ms later (1 / 32 s) one whole token is
// back, 31.249999 ms later it is not.
// REQ: OA-TRK-450
#[test]
fn a_source_confirms_a_burst_of_128_then_32_a_second_and_the_rest_wait_tentative() {
    assert_eq!((CONFIRM_BURST, CONFIRM_RATE_PER_S), (128, 32));
    let mut t = tracker_new(&config(1024)).unwrap();
    past_the_start(&mut t);
    for k in 0..129 {
        offer(&mut t, &report(0x100000 + k, 1, LATE));
    }
    for k in 0..129 {
        offer(&mut t, &report(0x100000 + k, 1, LATE + 1.0));
    }
    assert_eq!((t.stats.confirmed, t.stats.flood_held), (128, 1));
    assert!(!tracker_is_confirmed(&t, 0x100000 + 128));
    assert!(tracker_has_key(&t, 0x100000 + 128));
    // More reports of the held track add no count.
    offer(&mut t, &report(0x100000 + 128, 1, LATE + 1.0 + 0.031249999));
    assert_eq!((t.stats.confirmed, t.stats.flood_held), (128, 1));
    // The token that came back in 31.25 ms since the last take (at 1.0 s) confirms it.
    offer(&mut t, &report(0x100000 + 128, 1, LATE + 1.0 + 0.03125));
    assert_eq!((t.stats.confirmed, t.stats.flood_held), (129, 1));
    assert_eq!(tracker_source_pool(&t, 1), 0);
}

// A backed address is confirmed whatever the bucket holds, and one source's empty bucket does not
// slow another's.
// REQ: OA-TRK-450
#[test]
fn backed_tracks_and_other_sources_need_no_token_of_a_source_that_has_none() {
    let mut t = tracker_new(&config(1024)).unwrap();
    past_the_start(&mut t);
    for k in 0..200 {
        offer(&mut t, &report(0x100000 + k, 1, LATE));
        offer(&mut t, &report(0x100000 + k, 1, LATE + 1.0));
    }
    assert_eq!(t.stats.confirmed, 128);
    for k in 0..50 {
        offer(&mut t, &backed(report(0x200000 + k, 1, LATE + 1.5)));
        offer(&mut t, &backed(report(0x200000 + k, 1, LATE + 2.5)));
    }
    assert_eq!(t.stats.confirmed, 128 + 50);
    for k in 0..50 {
        offer(&mut t, &report(0x300000 + k, 2, LATE + 2.6));
        offer(&mut t, &report(0x300000 + k, 2, LATE + 3.6));
    }
    assert_eq!(t.stats.confirmed, 128 + 50 + 50);
}

// A report that something backs reaches a pooled track already begun: it leaves the pool at once
// and is confirmed without a token.
// REQ: OA-TRK-450
#[test]
fn a_later_backed_report_takes_a_pooled_track_out_of_the_pool() {
    let mut t = tracker_new(&config(256)).unwrap();
    offer(&mut t, &report(0x100000, 1, 0.0));
    assert_eq!(tracker_source_pool(&t, 1), 1);
    offer(&mut t, &backed(report(0x100000, 1, 1.0)));
    assert_eq!(tracker_source_pool(&t, 1), 0);
    assert!(tracker_is_confirmed(&t, 0x100000));
    assert_eq!(t.stats.flood_held, 0);
}

// A tentative track that expires gives its place back; so does one that ends in a sweep.
// REQ: OA-TRK-450
#[test]
fn an_expired_tentative_track_gives_its_place_in_the_pool_back() {
    let mut t = tracker_new(&config(256)).unwrap();
    for k in 0..128 {
        offer(&mut t, &report(0x100000 + k, 1, 0.0));
    }
    assert_eq!(tracker_source_pool(&t, 1), 128);
    let mut out = output_new(1 << 12);
    tracker_advance(&mut t, 1_000 * S + 61 * S, &mut out);
    assert_eq!(tracker_source_pool(&t, 1), 0);
    offer(&mut t, &report(0x101000, 1, 62.0));
    assert!(tracker_has_key(&t, 0x101000));
}

// A refused update rolled back puts the pool counts back to the track's marks: a confirmation
// inside the update left the pool, and the rollback takes the place again.
// REQ: OA-TRK-450
#[test]
fn a_rolled_back_confirmation_returns_the_track_to_its_pool() {
    let mut t = tracker_new(&config(256)).unwrap();
    offer(&mut t, &report(0x100000, 1, 0.0));
    let slot = lookup(&t, 0x100000).unwrap();
    let transaction = track_txn(&t, slot);
    offer(&mut t, &report(0x100000, 1, 1.0));
    assert_eq!(tracker_source_pool(&t, 1), 0);
    restore_track_txn(&mut t, slot, transaction);
    assert_eq!(tracker_source_pool(&t, 1), 1);
    assert_eq!(col(&t.code_conflict, slot, 0) & MARK_POOLED, MARK_POOLED);
    assert_eq!(col(&t.mv_first_sens, slot, 0), 1);
}

// A tracker checkpoint carries the pools and buckets, so a restored tracker refuses and holds as the
// source did.
// REQ: OA-TRK-450
#[test]
fn a_checkpoint_carries_the_pools_and_the_buckets() {
    let mut t = tracker_new(&config(256)).unwrap();
    past_the_start(&mut t);
    for k in 0..128 {
        offer(&mut t, &report(0x100000 + k, 1, LATE));
    }
    let mut copy = tracker_checkpoint(&t).unwrap();
    assert_eq!(tracker_source_pool(&copy, 1), 128);
    offer(&mut copy, &report(0x101000, 1, LATE));
    assert_eq!(tracker_stats(&copy).pool_refused, 1);
}

// Derivation: a table of 256 keeps an eighth, 32 places, for backed addresses. A source takes
// unbacked ones (up to its pool of 128 and a second source up to its own) until 32 places are free;
// the next unbacked address of any source is refused and counted with the pool refusals; a backed
// address still takes a place, down to the last one, and is refused as a full table only at none.
// REQ: OA-TRK-450
#[test]
fn unbacked_addresses_stop_at_the_reserve_and_backed_ones_use_it_to_the_last_place() {
    let mut t = tracker_new(&config(256)).unwrap();
    let mut k = 0;
    // Three sources of 64 take 192 places: 64 free, over the reserve of 32.
    for source in 1..=3u16 {
        for _ in 0..64 {
            offer(&mut t, &report(0x100000 + k, source, 0.0));
            k += 1;
        }
    }
    assert_eq!((t.stats.started, t.free.len()), (192, 64));
    // A fourth source takes 32 more, to 32 free, and then it is refused for the reserve although its
    // pool has room.
    for _ in 0..40 {
        offer(&mut t, &report(0x100000 + k, 4, 0.0));
        k += 1;
    }
    assert_eq!((t.stats.started, t.free.len()), (224, 32));
    assert_eq!((t.stats.pool_refused, tracker_source_pool(&t, 4)), (8, 32));
    assert_eq!(t.stats.capacity_refused, 0);
    // The reserve is for backed ones: 32 of them, then the table is full.
    for j in 0..33 {
        offer(&mut t, &backed(report(0x200000 + j, 1, 0.0)));
    }
    assert_eq!((t.stats.started, t.free.len()), (256, 0));
    assert_eq!((t.stats.capacity_refused, t.stats.pool_refused), (1, 8));
}

// Derivation: a table of 4,096 keeps 512 (the table is over 2,048). Unbacked tracks held tentative
// when the free places are at the reserve are not confirmed, however many tokens they have, and are
// counted once; a backed track still is.
// REQ: OA-TRK-450
#[test]
fn an_unbacked_track_is_not_confirmed_while_the_free_places_are_at_the_reserve() {
    let mut t = tracker_new(&config(4_096)).unwrap();
    past_the_start(&mut t);
    // 513 free places: 3,583 taken. Fill with backed addresses, then one unbacked one is taken.
    for j in 0..3_583 {
        offer(&mut t, &backed(report(0x200000 + j, 1, LATE)));
    }
    offer(&mut t, &report(0x100000, 2, LATE));
    assert_eq!(t.free.len(), 512);
    // It was taken with 513 free places and has no place left to confirm under: held.
    offer(&mut t, &report(0x100000, 2, LATE + 1.0));
    assert!(!tracker_is_confirmed(&t, 0x100000));
    assert_eq!(t.stats.flood_held, 1);
    // A backed report of the same address corroborates it and it confirms.
    offer(&mut t, &backed(report(0x100000, 2, LATE + 2.0)));
    assert!(tracker_is_confirmed(&t, 0x100000));
}

// Derivation: the buckets are not asked in the first 120 s after the first report, so 200
// uncorroborated tracks of one source confirm at once (a bucket would give 128) and each is counted
// as bypassed; the same 200 a second later than 120 s are held to 128.
// REQ: OA-TRK-450
#[test]
fn the_first_120_seconds_confirm_without_a_token_and_count_it() {
    let mut t = tracker_new(&config(1_024)).unwrap();
    for k in 0..200 {
        offer(&mut t, &report(0x100000 + k, 1, 0.0));
        offer(&mut t, &report(0x100000 + k, 1, 1.0));
    }
    assert_eq!((t.stats.confirmed, t.stats.flood_bypassed), (200, 200));
    assert_eq!(t.stats.flood_held, 0);
    // 119 s after the first report is still the window, 120 s is not.
    let mut out = output_new(1 << 12);
    tracker_advance(&mut t, 1_000 * S + 118 * S, &mut out);
    offer(&mut t, &report(0x300000, 1, 119.0));
    offer(&mut t, &report(0x300000, 1, 119.5));
    assert_eq!(t.stats.flood_bypassed, 201);
    offer(&mut t, &report(0x300001, 1, 120.0));
    offer(&mut t, &report(0x300001, 1, 120.5));
    assert_eq!((t.stats.flood_bypassed, t.stats.confirmed), (201, 202));
}

// Derivation: a table of 1,024 keeps a reserve of 128. In the first 120 s the pool limit (256) is lifted
// with the bucket, so one source's 1,000 lone addresses take every place above the reserve, 896, and the
// other 104 are refused for the reserve; the table is never full. Past 120 s the pool limit is back: a
// second tracker's source is held to 256 again.
// REQ: OA-TRK-450
#[test]
fn the_start_up_window_lifts_the_pool_but_not_the_reserve() {
    let mut t = tracker_new(&config(1_024)).unwrap();
    for k in 0..1_000 {
        offer(&mut t, &report(0x100000 + k, 1, 0.0));
    }
    assert_eq!((t.stats.started, tracker_source_pool(&t, 1)), (896, 896));
    assert_eq!(t.stats.pool_refused, 104);
    assert_eq!((t.free.len(), t.stats.capacity_refused), (128, 0));
    // A backed address still takes the reserve.
    offer(&mut t, &backed(report(0x500000, 2, 0.0)));
    assert_eq!(t.free.len(), 127);
    let mut u = tracker_new(&config(1_024)).unwrap();
    offer(&mut u, &backed(report(0x7F0000, 9, 0.0)));
    for k in 0..1_000 {
        offer(&mut u, &report(0x100000 + k, 1, 121.0));
    }
    assert_eq!(tracker_source_pool(&u, 1), 256);
    assert_eq!(u.stats.pool_refused, 744);
}

// Derivation: a table under 256 places has no reserve, so an unbacked track in the last free place
// is confirmed on its second report and the table fills with confirmed tracks (a reserve of 0 is
// never "reached").
// REQ: OA-TRK-450
#[test]
fn a_toy_table_confirms_its_last_free_place() {
    let mut t = tracker_new(&config(8)).unwrap();
    past_the_start(&mut t);
    for k in 0..8 {
        offer(&mut t, &report(0x100000 + k, 1, LATE));
    }
    assert_eq!(t.free.len(), 0);
    for k in 0..8 {
        offer(&mut t, &report(0x100000 + k, 1, LATE + 1.0));
    }
    assert_eq!(tracker_stats(&t).confirmed, 8);
    assert_eq!(tracker_stats(&t).flood_held, 0);
}

// A track held for the reserve counts once and carries the held mark; confirming it later clears the
// mark, and ending a track leaves no mark of backing or holding on its place.
// REQ: OA-TRK-450
#[test]
fn the_held_and_backed_marks_are_cleared_when_a_track_confirms_or_ends() {
    let mut t = tracker_new(&config(256)).unwrap();
    past_the_start(&mut t);
    // 223 backed aircraft leave 32 free places, the reserve.
    for k in 0..223 {
        offer(&mut t, &backed(report(0x200000 + k, 2, LATE)));
    }
    assert_eq!(t.free.len(), 33);
    offer(&mut t, &report(0x100000, 1, LATE));
    assert_eq!(t.free.len(), 32);
    let slot = lookup(&t, 0x100000).unwrap();
    offer(&mut t, &report(0x100000, 1, LATE + 1.0));
    assert_eq!(tracker_stats(&t).flood_held, 1);
    assert_eq!(col(&t.code_conflict, slot, 0) & MARK_HELD, MARK_HELD);
    // Backed places are given up: ending 8 backed tracks frees places above the reserve, and the held
    // track confirms on its next report with its held mark cleared.
    for k in 0..8 {
        let s = lookup(&t, 0x200000 + k).unwrap();
        end_track(&mut t, s, END_DROPPED);
    }
    offer(&mut t, &report(0x100000, 1, LATE + 2.0));
    assert_eq!(col(&t.code_conflict, slot, 0) & MARK_HELD, 0);
    assert_eq!(tracker_stats(&t).confirmed, 1);
    // Ending a backed, held track leaves neither mark behind.
    let backed_slot = lookup(&t, 0x200010).unwrap();
    put(
        &mut t.code_conflict,
        backed_slot,
        MARK_CORROBORATED | MARK_HELD,
    );
    end_track(&mut t, backed_slot, END_DROPPED);
    assert_eq!(
        col(&t.code_conflict, backed_slot, 0) & (MARK_CORROBORATED | MARK_HELD),
        0
    );
}

// Rolling back a track that was not in a pool (it was backed) does not put it in one.
// REQ: OA-TRK-450
#[test]
fn rolling_back_a_backed_track_does_not_enter_a_pool() {
    let mut t = tracker_new(&config(256)).unwrap();
    offer(&mut t, &backed(report(0x100000, 1, 0.0)));
    let slot = lookup(&t, 0x100000).unwrap();
    let transaction = track_txn(&t, slot);
    offer(&mut t, &backed(report(0x100000, 1, 1.0)));
    restore_track_txn(&mut t, slot, transaction);
    // Neither the source of the report nor the one a stale pool source would name holds a place.
    assert_eq!(tracker_source_pool(&t, 1), 0);
    assert_eq!(tracker_source_pool(&t, 0), 0);
    assert_eq!(col(&t.code_conflict, slot, 0) & MARK_POOLED, 0);
}
