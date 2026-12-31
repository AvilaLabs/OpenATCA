#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::super::*;
use super::*;
use crate::tracker_shown_velocity;
use crate::types::{output_clear, output_new, DEFAULT_CONFIG};

const S: i64 = NS_PER_S;
const A: u32 = 0xABC123;
const B: u32 = A + 1;
const C: u32 = A + 2;
const D: u32 = A + 3;
const E: u32 = A + 4;
const F: u32 = A + 5;

fn config() -> TrackerConfig {
    TrackerConfig {
        max_tracks: 8,
        out_capacity: 1 << 12,
        log_capacity: 64,
        ooo_window_ns: 30 * S,
        clock_step_limit_ns: 30 * S,
        drop_after_ns: 40 * S,
        init_confirm_window_icao_ns: 1,
        ..DEFAULT_CONFIG
    }
}

/// A report of `addr` at `t_ms`, `dlat_e7` north of its own place (a degree from its
/// neighbours), with an altitude.
fn report(addr: u32, t_ms: i64, dlat_e7: i32, sensor: u16) -> Measurement {
    Measurement {
        toa_ns: 1_000 * S + t_ms * (S / 1_000),
        pos_cov_m2: [100.0, 0.0, 100.0],
        lat_e7: dlat_e7,
        lon_e7: i32::try_from(addr - A).unwrap() * 10_000_000,
        alt_ft: 10_000,
        vrate_fpm: 0,
        alt_quant_ft: 25,
        addr,
        sensor,
        ident: 0o4321,
        category: 0xa3,
        flags: M_CORROBORATED,
        ..blank_measurement()
    }
}

/// A tracker at 47 s with `A` (full ring, an unconfirmed large move), `B` coasting, `C` and `F`
/// dropped (`C`'s slot still free), `D` tentative in its source's pool, and a far-ahead report
/// held.
fn scenario() -> Tracker {
    let cfg = config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    for s in 0..=30 {
        if s <= 20 {
            tracker_update(&mut t, &report(A, s * 1_000, 0, 1), &mut out);
        }
        tracker_update(&mut t, &report(B, s * 1_000, 0, 2), &mut out);
        if s <= 1 {
            tracker_update(&mut t, &report(C, s * 1_000, 0, 1), &mut out);
            tracker_update(&mut t, &report(F, s * 1_000, 0, 1), &mut out);
        }
    }
    let unbacked = Measurement {
        flags: 0,
        ..report(D, 45_000, 0, 2)
    };
    tracker_update(&mut t, &unbacked, &mut out);
    tracker_update(&mut t, &report(A, 46_000, 225_000, 1), &mut out);
    output_clear(&mut out);
    tracker_advance(&mut t, 1_047 * S, &mut out);
    let coasting = out.addr.iter().zip(&out.flags);
    assert!(coasting
        .into_iter()
        .any(|(&a, &f)| a == B && f & O_COAST != 0));
    tracker_update(&mut t, &report(E, 200_000, 0, 2), &mut out);

    assert_eq!(t.held_n, 1, "{:?}", t.stats);
    assert_eq!(usize::from(t.ring_len[0]), RING_DEPTH);
    assert!(move_active(&t, 0), "{:?}", t.stats);
    assert_ne!(t.mv_snap[0], NO_SNAP);
    assert_eq!(t.state[..5], [CONFIRMED, CONFIRMED, FREE, TENTATIVE, FREE]);
    assert_eq!(t.free.last(), Some(&2));
    t
}

fn encode(t: &Tracker) -> Vec<u8> {
    let mut enc = Enc::new();
    tracker_encode(t, &mut enc);
    enc.bytes
}

fn decode(bytes: &[u8]) -> Result<Tracker, CodecError> {
    let mut dec = Dec::new(bytes);
    let t = tracker_decode(&config(), &mut dec)?;
    dec.finish()?;
    Ok(t)
}

// REQ: OA-REG-150
#[test]
fn a_tracker_read_back_writes_the_bytes_it_was_read_from() {
    let t = scenario();
    let bytes = encode(&t);
    let back = decode(&bytes).unwrap();
    assert_eq!(encode(&back), bytes);
    assert_eq!(confirmed_slots(&back), confirmed_slots(&t));
}

// REQ: OA-REG-150
#[test]
fn a_tracker_read_back_does_what_the_written_one_does_at_every_later_report() {
    let mut original = scenario();
    let mut back = decode(&encode(&original)).unwrap();
    let capacity = config().out_capacity;
    let (mut want, mut got) = (output_new(capacity), output_new(capacity));
    for i in 0..200_i64 {
        let who = [A, B, E][usize::try_from(i % 3).unwrap()];
        let late = if i % 7 == 6 { 2_000 } else { 0 };
        let sensor = if who == A { 1 } else { 2 };
        let m = report(who, 47_000 + i * 400 - late, 0, sensor);
        tracker_update(&mut original, &m, &mut want);
        tracker_update(&mut back, &m, &mut got);
        // Compared as text: a row without a rate holds a NaN, which is not equal to itself.
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "report {i}");
        output_clear(&mut want);
        output_clear(&mut got);
    }
    // The further reports reached what they are here to reach.
    assert_eq!(lookup(&original, E), Some(2), "{:?}", original.stats);
    assert_eq!(original.stats.moves_rolled_back, 1, "{:?}", original.stats);
    assert!(original.stats.refiltered > 0, "{:?}", original.stats);
    assert_eq!(encode(&back), encode(&original));
}

// REQ: OA-REG-150
#[test]
fn bytes_that_do_not_fit_the_tables_are_refused_by_field_name() {
    let t = scenario();
    let good = encode(&t);
    let cut = &good[..good.len() - 1];
    assert_eq!(decode(cut).err(), Some(CodecError::Truncated));
    let mut long = good.clone();
    long.push(0);
    assert_eq!(decode(&long).err(), Some(CodecError::TrailingBytes));
    type Break = fn(&mut Tracker);
    let table: [(&str, Break); 10] = [
        ("key", |t| t.key.push(0)),
        ("high", |t| t.high = t.cfg.max_tracks + 1),
        // A slot in use at the first place never used.
        ("state", |t| t.state[t.high] = TENTATIVE),
        ("state", |t| t.state[0] = CONFIRMED + 1),
        ("cur", |t| t.cur.push(t.cur[0])),
        ("ring_len", |t| t.ring_len[0] = RING_DEPTH as u8 + 1),
        ("snaps", |t| t.snaps.resize(t.snap_pool + 1, blank_snap())),
        ("mv_snap", |t| t.mv_snap[0] = t.snaps.len() as u32),
        ("free", |t| t.free.push(0)),
        ("log.addr", |t| t.log.addr.resize(t.log.capacity + 1, 0)),
    ];
    for (field, spoil) in table {
        let mut bad = tracker_checkpoint(&t).unwrap();
        spoil(&mut bad);
        let refused = decode(&encode(&bad)).err();
        assert_eq!(refused, Some(CodecError::BadValue(field)), "{field}");
    }
}

// The velocity heard is a part of the state: refused by the filter or not, a tracker read back shows
// it, and what follows it, as the written one does.
// REQ: OA-REG-150, OA-TRK-493
#[test]
fn a_tracker_read_back_shows_the_velocity_the_written_one_does() {
    let cfg = config();
    let mut out = output_new(cfg.out_capacity);
    let own = |s: i64, dlat_e7: i32| Measurement {
        vel_east_mps: 100.0 + s as f32,
        vel_north_mps: 60.0,
        vel_cov_m2s2: [100.0, 0.0, 100.0],
        flags: M_HAS_VEL | M_CORROBORATED,
        ..report(
            A,
            s * 1_000,
            dlat_e7,
            crate::source_contract::ReportKind::Direct.sensor(),
        )
    };
    let mut t = tracker_new(&cfg).unwrap();
    for s in 0..=20 {
        tracker_update(&mut t, &own(s, 0), &mut out);
    }
    // 14 s on and 9 km off: the filter refuses the place, and nothing is near enough to check by.
    tracker_update(&mut t, &own(34, 810_000), &mut out);
    assert_eq!(t.stats.jump_rejected, 1, "{:?}", t.stats);
    let mut back = decode(&encode(&t)).unwrap();
    let shown = |t: &Tracker, s: i64| tracker_shown_velocity(t, A, (1_000 + s) * S);
    assert_eq!(shown(&t, 40), Some((134.0, 60.0)));
    assert_eq!(shown(&back, 40), shown(&t, 40));
    for t in [&mut t, &mut back] {
        tracker_update(t, &own(41, 0), &mut out);
    }
    assert_eq!(shown(&back, 42), shown(&t, 42));
}
