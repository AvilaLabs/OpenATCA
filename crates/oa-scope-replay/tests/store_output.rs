//! The store built straight from a tracker output equals the store built from the columns the
//! display adapter makes of it, row for row, on random tables (OA-REG-090).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_scope_replay::adapt::{row_columns, ColumnBuf};
use oa_scope_replay::rows::RowStore;
use oa_scope_replay::store::{
    store_add, store_add_output, store_drop_unused, store_finish, store_reset,
};
use oa_track::{output_new, TrackOutput, NO_IDENT, NO_IDENT_NS};

fn lcg(seed: &mut u64) -> u32 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 33) as u32
}

fn random_output(seed: &mut u64, rows: usize) -> TrackOutput {
    let mut o = output_new(rows.max(1));
    let pick = |seed: &mut u64, n: u32| lcg(seed) % n;
    for _ in 0..rows {
        o.t_ns.push(i64::from(pick(seed, 6)) * 1_000_000_000);
        o.addr.push(pick(seed, 12));
        // Valid, absent, out-of-range and conflicted identities.
        let (ident, ident_ns, conflict) = match pick(seed, 5) {
            0 => (NO_IDENT, NO_IDENT_NS, 0),
            1 => (pick(seed, 0o10000) as u16, 5, 0),
            2 => (NO_IDENT, 7, 1 + pick(seed, 3) as u8),
            3 => (0o7777 + 1 + pick(seed, 9) as u16, 5, 0),
            _ => (pick(seed, 0o10000) as u16, NO_IDENT_NS, pick(seed, 2) as u8),
        };
        o.ident.push(ident);
        o.ident_ns.push(ident_ns);
        o.ident_conflict.push(conflict);
        o.lat_e7.push(pick(seed, 1000) as i32);
        o.lon_e7.push(pick(seed, 1000) as i32);
        let f = |seed: &mut u64| match pick(seed, 8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => 1.0e9,
            _ => pick(seed, 400) as f32 - 200.0,
        };
        o.vel_east_mps.push(f(seed));
        o.vel_north_mps.push(f(seed));
        let cov = match pick(seed, 6) {
            0 => [f32::NAN, 0.0, 1.0],
            1 => [1.0e38, 0.0, 1.0e38],
            _ => [pick(seed, 900) as f32, 0.0, pick(seed, 900) as f32],
        };
        o.pos_cov_m2.push(cov);
        o.vel_cov_m2s2.push([1.0, 0.0, 1.0]);
        o.turn_rate_rps.push(0.0);
        o.alt_ft.push(f(seed) * 1000.0);
        o.alt_var_ft2.push(100.0);
        o.vrate_fpm.push(f(seed) * 10.0);
        o.vrate_var_fps2.push(match pick(seed, 4) {
            0 => f32::NAN,
            1 => 400.0,
            _ => 1.0,
        });
        o.mu_h.push([1.0, 0.0]);
        o.mu_v.push([1.0, 0.0]);
        o.flags.push(pick(seed, 1 << 11) as u16);
    }
    o
}

fn from_columns(
    store: &mut RowStore,
    o: &TrackOutput,
    meas: Option<&[i64]>,
    keep: i64,
) -> Result<oa_scope_replay::rows::StoreStats, oa_scope_replay::rows::RowsError> {
    let mut buf = ColumnBuf::default();
    let mut cols = row_columns(o, &mut buf);
    cols.meas_ns = meas;
    store_add(store, &cols, keep)
}

// REQ: OA-REG-090
#[test]
fn the_store_built_from_the_output_equals_the_store_built_from_its_columns() {
    let mut seed = 0x1234_5678_9ABC_DEF1_u64;
    let mut a = RowStore::default();
    let mut b = RowStore::default();
    for case in 0..2_000 {
        let rows = (lcg(&mut seed) % 40) as usize;
        let mut o = random_output(&mut seed, rows);
        // A short column now and then, and a measurement column of the wrong length.
        match case % 17 {
            3 => {
                o.flags.pop();
            }
            5 => {
                o.pos_cov_m2.pop();
            }
            7 => {
                o.vrate_var_fps2.pop();
            }
            11 => {
                o.addr.pop();
            }
            _ => {}
        }
        let meas: Vec<i64> = (0..rows)
            .map(|_| i64::from(lcg(&mut seed) % 7) * 500_000_000)
            .collect();
        let meas_arg = match case % 13 {
            0 => None,
            1 => Some(&meas[..meas.len().saturating_sub(1)]),
            _ => Some(meas.as_slice()),
        };
        let keep = i64::from(lcg(&mut seed) % 4) * 1_000_000_000;
        // The stores are kept from frame to frame, as the session keeps its own.
        store_reset(&mut a);
        store_reset(&mut b);
        let got = store_add_output(&mut a, &o, meas_arg, keep);
        let want = from_columns(&mut b, &o, meas_arg, keep);
        assert_eq!(got, want, "case {case}");
        assert_eq!(store_finish(&mut a), store_finish(&mut b));
        store_drop_unused(&mut a);
        store_drop_unused(&mut b);
        // Debug, not ==: an unknown radius is NaN, which is not equal to itself.
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "case {case}");
    }
}

// REQ: OA-REG-090
#[test]
fn an_empty_output_adds_nothing() {
    let o = output_new(1);
    let mut store = RowStore::default();
    let stats = store_add_output(&mut store, &o, Some(&[]), 0).unwrap();
    assert_eq!(stats.rows_in, 0);
    assert_eq!(store, RowStore::default());
}
