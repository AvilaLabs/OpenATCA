//! The frame state digest sees every field of every list it writes as bytes, the order and the
//! length of those lists, and the rest of the frame as text.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log_state::state_digest;
use crate::runtime::{regional_step, RegionalFrame};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::surveillance::ObservedTrack;
use oa_ca::{Alert, AltLost};

/// A real frame of a small synthetic run, its canonical lists emptied.
fn base() -> RegionalFrame {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 60,
        variant: LoadVariant::Conus,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let mut frame = None;
    for second in 1..=6 {
        frame = Some(regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap());
    }
    let mut frame = frame.unwrap();
    frame.surveillance.tracks.clear();
    frame.surveillance.flags.clear();
    frame.surveillance.ca_open.clear();
    frame.surveillance.ca_closed.clear();
    frame.surveillance.ca_altitude_lost.clear();
    frame
}

fn track(n: u8) -> ObservedTrack {
    ObservedTrack {
        state_ns: 1_000 + i64::from(n),
        newest_source_ns: 2_000 + i64::from(n),
        address: 0xabc000 + u32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        altitude_ft: 10_000 + i32::from(n),
        vertical_rate_fpm: 100 + i32::from(n),
        east_mmps: 200 + i32::from(n),
        north_mmps: 300 + i32::from(n),
        r95_mm: 400 + u32::from(n),
    }
}

fn alert(n: u8) -> Alert {
    Alert {
        addr_a: 0xabc000 + u32::from(n),
        addr_b: 0xdef000 + u32::from(n),
        start_ns: 10 + i64::from(n),
        end_ns: 20 + i64::from(n),
        peak_ns: 15 + i64::from(n),
        ttl_first_s: 60.0 + f32::from(n),
        ttl_peak_s: 30.0 + f32::from(n),
        h_now_peak_m: 1000.0 + f32::from(n),
        h_miss_peak_m: 900.0 + f32::from(n),
        min_h_miss_m: 800.0 + f32::from(n),
        min_v_miss_ft: 500.0 + f32::from(n),
        h_eff_m: 5000.0 + f32::from(n),
        v_eff_ft: 1000.0 + f32::from(n),
        alt_ft: 12_000.0 + f32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        ticks_conflict: 5 + u32::from(n),
        ticks_current: 3 + u32::from(n),
        ticks_unevaluated: 1 + u32::from(n),
        flags: 7 + u16::from(n),
        ground_either: 1,
    }
}

fn lost(n: u8) -> AltLost {
    AltLost {
        t_ns: 50 + i64::from(n),
        addr: 0xabc000 + u32::from(n),
        last_alt_ft: 9000.0 + f32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        flags: 2,
        ground: 0,
    }
}

/// A frame with two of each list, so a change to the first element is a change inside a list.
fn full() -> RegionalFrame {
    let mut frame = base();
    let s = &mut frame.surveillance;
    s.tracks = vec![track(1), track(2)];
    s.flags = vec![0x0101, 0x0202];
    s.ca_open = vec![alert(1), alert(2)];
    s.ca_closed = vec![alert(3), alert(4)];
    s.ca_altitude_lost = vec![lost(1), lost(2)];
    frame
}

/// A change to one field, the smallest that changes its bits.
trait Nudge {
    fn nudge(self) -> Self;
}

macro_rules! nudge_int {
    ($($t:ty),+) => { $( impl Nudge for $t { fn nudge(self) -> Self { self ^ 1 } } )+ };
}
nudge_int!(u8, u16, u32, i32, i64);

impl Nudge for f32 {
    fn nudge(self) -> Self {
        f32::from_bits(self.to_bits() ^ 1)
    }
}

/// For each listed field of `$ty`, the digest changes when only that field of the first element
/// of `$list` changes. The pattern has no `..`, so a field missing from the list does not compile.
macro_rules! every_field_counts {
    ($ty:ident, $list:ident, [$($field:ident),+ $(,)?]) => {{
        fn all_listed(value: &$ty) {
            let $ty { $($field: _),+ } = value;
        }
        let frame = full();
        all_listed(&frame.surveillance.$list[0]);
        let before = state_digest(&frame);
        $(
            let mut changed = frame.clone();
            changed.surveillance.$list[0].$field = changed.surveillance.$list[0].$field.nudge();
            assert_ne!(
                state_digest(&changed),
                before,
                concat!(stringify!($ty), ".", stringify!($field), " is not in the digest")
            );
        )+
    }};
}

// REQ: OA-REG-006
#[test]
fn every_field_of_an_observed_track_is_in_the_state_digest() {
    every_field_counts!(
        ObservedTrack,
        tracks,
        [
            state_ns,
            newest_source_ns,
            address,
            lat_e7,
            lon_e7,
            altitude_ft,
            vertical_rate_fpm,
            east_mmps,
            north_mmps,
            r95_mm
        ]
    );
}

// REQ: OA-REG-006
#[test]
fn every_field_of_an_open_alert_is_in_the_state_digest() {
    every_field_counts!(
        Alert,
        ca_open,
        [
            addr_a,
            addr_b,
            start_ns,
            end_ns,
            peak_ns,
            ttl_first_s,
            ttl_peak_s,
            h_now_peak_m,
            h_miss_peak_m,
            min_h_miss_m,
            min_v_miss_ft,
            h_eff_m,
            v_eff_ft,
            alt_ft,
            lat_e7,
            lon_e7,
            ticks_conflict,
            ticks_current,
            ticks_unevaluated,
            flags,
            ground_either
        ]
    );
}

// REQ: OA-REG-006
#[test]
fn every_field_of_a_closed_alert_is_in_the_state_digest() {
    every_field_counts!(
        Alert,
        ca_closed,
        [
            addr_a,
            addr_b,
            start_ns,
            end_ns,
            peak_ns,
            ttl_first_s,
            ttl_peak_s,
            h_now_peak_m,
            h_miss_peak_m,
            min_h_miss_m,
            min_v_miss_ft,
            h_eff_m,
            v_eff_ft,
            alt_ft,
            lat_e7,
            lon_e7,
            ticks_conflict,
            ticks_current,
            ticks_unevaluated,
            flags,
            ground_either
        ]
    );
}

// REQ: OA-REG-006
#[test]
fn every_field_of_an_altitude_loss_is_in_the_state_digest() {
    every_field_counts!(
        AltLost,
        ca_altitude_lost,
        [t_ns, addr, last_alt_ft, lat_e7, lon_e7, flags, ground]
    );
}

// REQ: OA-REG-006
#[test]
fn every_flag_word_is_in_the_state_digest() {
    let frame = full();
    let before = state_digest(&frame);
    for index in 0..2 {
        let mut changed = frame.clone();
        changed.surveillance.flags[index] ^= 1;
        assert_ne!(state_digest(&changed), before, "flag {index}");
    }
}

// REQ: OA-REG-006
#[test]
fn order_length_and_the_list_an_element_is_in_are_in_the_state_digest() {
    let frame = full();
    let before = state_digest(&frame);
    let digest = |edit: &dyn Fn(&mut RegionalFrame)| {
        let mut changed = frame.clone();
        edit(&mut changed);
        state_digest(&changed)
    };
    let mut seen = vec![before];
    let mut differs = |value: [u8; 32], what: &str| {
        assert!(!seen.contains(&value), "{what} did not change the digest");
        seen.push(value);
    };
    differs(
        digest(&|f| f.surveillance.tracks.swap(0, 1)),
        "tracks reordered",
    );
    differs(
        digest(&|f| f.surveillance.tracks.truncate(1)),
        "tracks shortened",
    );
    differs(
        digest(&|f| f.surveillance.flags.swap(0, 1)),
        "flags reordered",
    );
    differs(
        digest(&|f| f.surveillance.flags.truncate(1)),
        "flags shortened",
    );
    differs(
        digest(&|f| f.surveillance.ca_open.swap(0, 1)),
        "open reordered",
    );
    differs(
        digest(&|f| f.surveillance.ca_open.truncate(1)),
        "open shortened",
    );
    differs(
        digest(&|f| f.surveillance.ca_closed.swap(0, 1)),
        "closed reordered",
    );
    differs(
        digest(&|f| f.surveillance.ca_altitude_lost.swap(0, 1)),
        "altitude losses reordered",
    );
    differs(
        digest(&|f| f.surveillance.ca_altitude_lost.truncate(1)),
        "altitude losses shortened",
    );
    // The last open alert moved to the front of the closed list: the two lists hold the same
    // elements in the same order overall, and still differ.
    differs(
        digest(&|f| {
            let moved = f.surveillance.ca_open.pop().unwrap();
            f.surveillance.ca_closed.insert(0, moved);
        }),
        "an alert moved from open to closed",
    );
    // The first closed alert moved to the end of the open list.
    differs(
        digest(&|f| {
            let moved = f.surveillance.ca_closed.remove(0);
            f.surveillance.ca_open.push(moved);
        }),
        "an alert moved from closed to open",
    );
}

// REQ: OA-REG-006
#[test]
fn the_rest_of_the_frame_is_in_the_state_digest_as_text() {
    let frame = full();
    let before = state_digest(&frame);
    let mut changed = frame.clone();
    changed.sequence ^= 1;
    assert_ne!(state_digest(&changed), before, "sequence");
    let mut changed = frame.clone();
    changed.surveillance.time_ns ^= 1;
    assert_ne!(state_digest(&changed), before, "surveillance.time_ns");
    let mut changed = frame.clone();
    changed.console_text.push('x');
    assert_ne!(state_digest(&changed), before, "console_text");
    assert_eq!(
        state_digest(&frame.clone()),
        before,
        "a copy digests the same"
    );
}

// REQ: OA-REG-006
#[test]
fn the_state_digest_is_not_the_digest_of_the_debug_text() {
    let frame = full();
    assert_ne!(
        state_digest(&frame),
        oa_sha256::sha256(format!("{frame:?}").as_bytes())
    );
}
