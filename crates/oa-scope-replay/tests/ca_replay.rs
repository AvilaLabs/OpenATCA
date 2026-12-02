//! Conflict alert and measurement age in the replay: a converging pair draws the alert line and a
//! diverging pair does not, and a track's measurement time reaches the display so `OLD nn` shows
//! only when the newest measurement really is that old.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::model::{empty_model, Meta};
use oa_display::project::projection_new;
use oa_display::traffic::{
    targets_columns, targets_new, T_MEASUREMENT_AGE_UNKNOWN, T_MEASUREMENT_OLD,
};
use oa_scope_replay::adapt::{meas_index, row_columns_with_meas, ColumnBuf};
use oa_scope_replay::ca::{replay_ca_frame, replay_ca_new, replay_ca_open};
use oa_scope_replay::frame::{replay_build, replay_new, Replay, ReplayConfig};
use oa_scope_replay::rows::{targets_at, Callsigns, RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{store_add, store_finish};
use oa_track::{
    output_new, Measurement, TrackOutput, M_HAS_VEL, NO_IDENT, O_COAST, O_HAS_ALT, O_TICK,
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);
const S: i64 = 1_000_000_000;
const T0: i64 = 1_794_772_800 * S;

fn push(o: &mut TrackOutput, t_ns: i64, addr: u32, pos: (i32, i32), vel: (f32, f32), flags: u16) {
    o.t_ns.push(t_ns);
    o.addr.push(addr);
    o.ident.push(u16::MAX);
    o.ident_ns.push(i64::MIN);
    o.ident_conflict.push(0);
    o.lat_e7.push(pos.0);
    o.lon_e7.push(pos.1);
    o.vel_east_mps.push(vel.0);
    o.vel_north_mps.push(vel.1);
    o.pos_cov_m2.push([100.0, 0.0, 100.0]);
    o.vel_cov_m2s2.push([1.0, 0.0, 1.0]);
    o.turn_rate_rps.push(0.0);
    o.alt_ft.push(10_000.0);
    o.alt_var_ft2.push(100.0);
    o.vrate_fpm.push(0.0);
    o.vrate_var_fps2.push(1.0);
    o.mu_h.push([1.0, 0.0]);
    o.mu_v.push([1.0, 0.0]);
    o.flags.push(flags | O_HAS_ALT);
}

fn meas(addr: u32, toa_ns: i64) -> Measurement {
    Measurement {
        toa_ns,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [4.0, 0.0, 4.0],
        vel_east_mps: 100.0,
        vel_north_mps: 0.0,
        lat_e7: ORD.0,
        lon_e7: ORD.1,
        alt_ft: 10_000,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 1,
        ident: NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

fn store_with_meas(o: &TrackOutput, measurements: &[Measurement]) -> RowStore {
    let index = meas_index(measurements);
    let mut buf = ColumnBuf::default();
    let mut s = RowStore::default();
    store_add(
        &mut s,
        &row_columns_with_meas(o, &mut buf, &index),
        i64::MIN,
    )
    .unwrap();
    assert_eq!(store_finish(&mut s), 0);
    s
}

/// The flags and age shown for address 1 at `at`.
fn shown_at(store: &RowStore, at: i64) -> (u16, u16) {
    let mut set = targets_new(2).unwrap();
    let proj = projection_new(ORD.0, ORD.1, 30.0, 800, 600, 0).unwrap();
    targets_at(
        store,
        &Callsigns::default(),
        at,
        &DEFAULT_CONVERT,
        &proj,
        &mut set,
    );
    let c = targets_columns(&set);
    (c.flags[0], c.meas_age_s[0])
}

// REQ: OA-DSP-099
#[test]
fn a_track_updated_a_moment_ago_has_no_old_tag_and_one_coasting_past_30_s_has() {
    let mut o = output_new(64);
    // Measured at T0 and T0 + 10 s, then silent: the tracker keeps emitting coasting rows.
    for k in 0..=50i64 {
        let flags = if k > 10 { O_COAST | O_TICK } else { O_TICK };
        push(&mut o, T0 + k * S, 1, ORD, (100.0, 0.0), flags);
    }
    let store = store_with_meas(&o, &[meas(1, T0), meas(1, T0 + 10 * S)]);
    // Just measured: no tag, no age.
    assert_eq!(shown_at(&store, T0 + 10 * S), (0, 0));
    // 29 s after the last measurement: not yet old.
    let (flags, age) = shown_at(&store, T0 + 39 * S);
    assert_eq!(flags & T_MEASUREMENT_OLD, 0);
    assert_eq!(age, 0);
    // 30 s and 40 s after it: old, with the whole seconds.
    let (flags, age) = shown_at(&store, T0 + 40 * S);
    assert_eq!((flags & T_MEASUREMENT_OLD, age), (T_MEASUREMENT_OLD, 30));
    let (flags, age) = shown_at(&store, T0 + 50 * S);
    assert_eq!((flags & T_MEASUREMENT_OLD, age), (T_MEASUREMENT_OLD, 40));
    // Never shown as an unknown age: the measurement time is known.
    assert_eq!(flags & T_MEASUREMENT_AGE_UNKNOWN, 0);
}

// REQ: OA-DSP-099
#[test]
fn a_row_with_no_measurement_of_its_address_still_reads_age_unknown() {
    let mut o = output_new(8);
    push(&mut o, T0, 1, ORD, (100.0, 0.0), O_TICK);
    let store = store_with_meas(&o, &[meas(2, T0)]);
    let (flags, _) = shown_at(&store, T0);
    assert_ne!(flags & T_MEASUREMENT_AGE_UNKNOWN, 0);
}

fn replay() -> Replay {
    let model = empty_model(Meta {
        nasr_effective: 0,
        cifp_cycle: 0,
        artcc: "SYN".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    replay_new(
        model,
        &ReplayConfig {
            centre_lat_e7: ORD.0,
            centre_lon_e7: ORD.1,
            range_nm: 30.0,
            width: 800,
            height: 600,
            max_targets: 8,
            style: oa_display::traffic::DEFAULT_STYLE,
            convert: DEFAULT_CONVERT,
        },
    )
    .unwrap()
}

/// The texts of the last build.
fn texts(r: &Replay) -> Vec<String> {
    (0..r.list.texts.x.len())
        .map(|i| {
            let (start, len) = (r.list.texts.start[i] as usize, r.list.texts.len[i] as usize);
            r.list.text[start..start + len].to_string()
        })
        .collect()
}

/// Two aircraft 10 km apart on one parallel at one altitude, a (m/s east) each.
fn pair_store(east_a: f32, east_b: f32) -> RowStore {
    let mut o = output_new(64);
    for k in 0..=20i64 {
        let t = T0 + k * S;
        let (da, db) = (f64::from(east_a) * k as f64, f64::from(east_b) * k as f64);
        // 1 degree of longitude is about 82.7 km here: 1e-7 degree is 8.27 mm.
        let e7 = |m: f64| (m / 0.00827) as i32;
        push(&mut o, t, 1, (ORD.0, ORD.1 + e7(da)), (east_a, 0.0), O_TICK);
        push(
            &mut o,
            t,
            2,
            (ORD.0, ORD.1 + e7(10_000.0 + db)),
            (east_b, 0.0),
            O_TICK,
        );
    }
    let measurements: Vec<Measurement> = (0..=20)
        .flat_map(|k| [meas(1, T0 + k * S), meas(2, T0 + k * S)])
        .collect();
    store_with_meas(&o, &measurements)
}

fn alert_line(east_a: f32, east_b: f32) -> (u64, String, usize) {
    let store = pair_store(east_a, east_b);
    let mut r = replay();
    let mut ca = replay_ca_new(8, 600 * S).unwrap();
    let mut open = 0;
    // Three frames a second apart, so the cycle runs more than once.
    for k in 10..13i64 {
        replay_build(&mut r, &store, &Callsigns::default(), T0 + k * S, "T").unwrap();
        open = replay_ca_frame(&mut r, &mut ca, T0 + k * S).unwrap();
    }
    let line = texts(&r)
        .into_iter()
        .find(|t| t.starts_with("CA "))
        .expect("the status line is drawn every frame");
    (open, line, replay_ca_open(&ca).len())
}

// REQ: OA-DSP-027
#[test]
fn a_converging_pair_draws_the_conflict_alert() {
    // A flies east at 200 m/s, B flies west at 200 m/s, 10 km ahead: they meet in 25 s.
    let (open, line, in_state) = alert_line(200.0, -200.0);
    assert_eq!(open, 1);
    assert_eq!(in_state, 1);
    assert_eq!(line, "CA ACTIVE, 1 ALERTS");
}

// REQ: OA-DSP-027
#[test]
fn a_diverging_pair_draws_no_alert() {
    // A flies west and B east: the gap only grows.
    let (open, line, in_state) = alert_line(-200.0, 200.0);
    assert_eq!(open, 0);
    assert_eq!(in_state, 0);
    assert_eq!(line, "CA ACTIVE, 0 ALERTS");
}

fn legend_head(nasr: u32, cifp: u32) -> String {
    let model = empty_model(Meta {
        nasr_effective: nasr,
        cifp_cycle: cifp,
        artcc: "SYNTHETIC".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    let mut r = replay_new(
        model,
        &ReplayConfig {
            centre_lat_e7: ORD.0,
            centre_lon_e7: ORD.1,
            range_nm: 30.0,
            width: 800,
            height: 600,
            max_targets: 8,
            style: oa_display::traffic::DEFAULT_STYLE,
            convert: DEFAULT_CONVERT,
        },
    )
    .unwrap();
    replay_build(&mut r, &RowStore::default(), &Callsigns::default(), T0, "T").unwrap();
    texts(&r)
        .into_iter()
        .find(|t| t.starts_with("SYNTHETIC"))
        .unwrap()
}

// REQ: OA-DSP-007
#[test]
fn a_model_with_no_source_cycles_claims_no_nasr_or_cifp_in_the_legend() {
    assert!(legend_head(0, 0).starts_with("SYNTHETIC  NORTH UP  RANGE 30"));
    assert!(
        legend_head(20_261_029, 2611).starts_with("SYNTHETIC NASR 20261029 CIFP 2611  NORTH UP")
    );
}
