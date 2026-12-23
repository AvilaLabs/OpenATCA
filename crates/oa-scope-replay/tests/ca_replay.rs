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
use oa_ca::{AIRBORNE, F_COAST, F_UNCERTAIN};
use oa_display::project::projection_new;
use oa_display::traffic::{
    targets_columns, targets_new, T_MEASUREMENT_AGE_UNKNOWN, T_MEASUREMENT_OLD,
};
use oa_scope_replay::adapt::{meas_index, row_columns_with_meas, ColumnBuf};
use oa_scope_replay::ca::{
    ca_track_of, replay_ca_cycle, replay_ca_frame, replay_ca_marks, replay_ca_new, replay_ca_open,
    replay_ca_status,
};
use oa_scope_replay::frame::{
    replay_build, replay_build_prepared, replay_new, replay_prepare, Replay, ReplayConfig,
};
use oa_scope_replay::rows::{targets_at, Callsigns, RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{store_add, store_finish};
use oa_track::{
    output_new, Measurement, TrackOutput, M_HAS_VEL, NO_IDENT, O_COAST, O_HAS_ALT, O_TICK,
    O_UNCERTAIN,
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);
const S: i64 = 1_000_000_000;
const T0: i64 = 1_794_772_800 * S;

fn push_at(
    o: &mut TrackOutput,
    t_ns: i64,
    addr: u32,
    pos: (i32, i32),
    vel: (f32, f32),
    alt_ft: f32,
    flags: u16,
) {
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
    o.alt_ft.push(alt_ft);
    o.alt_var_ft2.push(100.0);
    o.vrate_fpm.push(0.0);
    o.vrate_var_fps2.push(1.0);
    o.mu_h.push([1.0, 0.0]);
    o.mu_v.push([1.0, 0.0]);
    o.flags.push(flags | O_HAS_ALT);
}

fn push(o: &mut TrackOutput, t_ns: i64, addr: u32, pos: (i32, i32), vel: (f32, f32), flags: u16) {
    push_at(o, t_ns, addr, pos, vel, 10_000.0, flags);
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
    // Address 2 has no measurement of its own; address 1, just before it, has one.
    push(&mut o, T0, 2, ORD, (100.0, 0.0), O_TICK);
    let store = store_with_meas(&o, &[meas(1, T0)]);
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

/// One aircraft of a scene: where it is at the first second (metres east and north of the
/// centre), its velocity in m/s and its altitude.
#[derive(Clone, Copy)]
struct Ac {
    east_m: f64,
    north_m: f64,
    ve: f32,
    vn: f32,
    alt_ft: f32,
}

/// Rows of `a` and `b` for 0 to 20 s, one a second.
fn scene_store(a: Ac, b: Ac) -> RowStore {
    // 1e-7 degree is 1.112 cm of latitude and 0.827 cm of longitude here.
    let pos = |p: &Ac, k: f64| {
        (
            ORD.0 + ((p.north_m + f64::from(p.vn) * k) / 0.011_12) as i32,
            ORD.1 + ((p.east_m + f64::from(p.ve) * k) / 0.008_27) as i32,
        )
    };
    let mut o = output_new(64);
    for k in 0..=20i64 {
        for (addr, p) in [(1, &a), (2, &b)] {
            push_at(
                &mut o,
                T0 + k * S,
                addr,
                pos(p, k as f64),
                (p.ve, p.vn),
                p.alt_ft,
                O_TICK,
            );
        }
    }
    let measurements: Vec<Measurement> = (0..=20)
        .flat_map(|k| [meas(1, T0 + k * S), meas(2, T0 + k * S)])
        .collect();
    store_with_meas(&o, &measurements)
}

const fn ac(east_m: f64, north_m: f64, ve: f32, vn: f32, alt_ft: f32) -> Ac {
    Ac {
        east_m,
        north_m,
        ve,
        vn,
        alt_ft,
    }
}

/// Alerts open, the status line, its place, and the alerts in the state, after frames at 10, 11
/// and 12 s.
fn run_scene(a: Ac, b: Ac) -> (u64, String, (i32, i32, u8), usize) {
    let store = scene_store(a, b);
    let mut r = replay();
    let mut ca = replay_ca_new(8, 600 * S).unwrap();
    let mut open = 0;
    // Three frames a second apart, so the cycle runs more than once.
    for k in 10..13i64 {
        replay_build(&mut r, &store, &Callsigns::default(), T0 + k * S, "T").unwrap();
        open = replay_ca_frame(&mut r, &mut ca, T0 + k * S).unwrap();
    }
    assert_eq!(ca.cycles, 3);
    let at = texts(&r).iter().position(|t| t.starts_with("CA ")).unwrap();
    let place = (
        r.list.texts.x[at],
        r.list.texts.y[at],
        r.list.texts.align[at],
    );
    (
        open,
        texts(&r)[at].clone(),
        place,
        replay_ca_open(&ca).len(),
    )
}

fn alerts(a: Ac, b: Ac) -> u64 {
    run_scene(a, b).0
}

// REQ: OA-DSP-027
#[test]
fn a_converging_pair_draws_the_conflict_alert() {
    // A flies east at 200 m/s, B flies west at 200 m/s, 10 km ahead: they meet in 25 s.
    let (open, line, place, in_state) = run_scene(
        ac(0.0, 0.0, 200.0, 0.0, 10_000.0),
        ac(10_000.0, 0.0, -200.0, 0.0, 10_000.0),
    );
    assert_eq!((open, in_state), (1, 1));
    assert_eq!(line, "CA ACTIVE, 1 ALERT");
    // And under it, that this 3 NM is judged with no check of the reports.
    let store = scene_store(
        ac(0.0, 0.0, 200.0, 0.0, 10_000.0),
        ac(10_000.0, 0.0, -200.0, 0.0, 10_000.0),
    );
    let (mut r, mut ca) = (replay(), replay_ca_new(8, 600 * S).unwrap());
    tagged_frame(&mut r, &mut ca, &store, T0 + 10 * S);
    let note = "CA AT 3 NM, NO ELIGIBILITY CHECK";
    assert_eq!(texts(&r).iter().filter(|t| *t == note).count(), 1);
    // At the right of the legend strip: 10 px from the right edge, 20 px down.
    assert_eq!(
        place,
        ((800 - 10) * 16, 20 * 16, oa_display::list::ALIGN_RIGHT)
    );
}

// REQ: OA-DSP-027
#[test]
fn a_diverging_pair_draws_no_alert() {
    let (open, line, _, in_state) = run_scene(
        ac(0.0, 0.0, -200.0, 0.0, 10_000.0),
        ac(10_000.0, 0.0, 200.0, 0.0, 10_000.0),
    );
    assert_eq!((open, in_state), (0, 0));
    assert_eq!(line, "CA ACTIVE, 0 ALERTS");
}

// REQ: OA-DSP-027
#[test]
fn the_velocity_given_to_conflict_alert_is_the_aircrafts_own_in_both_axes() {
    // A flies north and B flies east, both reaching one point in 20 s: a conflict.
    let meet = (
        ac(0.0, 0.0, 0.0, 200.0, 10_000.0),
        ac(-4_000.0, 4_000.0, 200.0, 0.0, 10_000.0),
    );
    assert_eq!(alerts(meet.0, meet.1), 1);
    // B starts three times as far back: it reaches the point after A has left.
    assert_eq!(
        alerts(meet.0, ac(-12_000.0, 4_000.0, 200.0, 0.0, 10_000.0)),
        0
    );
    // B three times as far back but three times as fast meets A at the same moment.
    assert_eq!(
        alerts(meet.0, ac(-12_000.0, 4_000.0, 600.0, 0.0, 10_000.0)),
        1
    );
}

// REQ: OA-DSP-027
#[test]
fn the_horizontal_and_vertical_limits_are_three_nautical_miles_and_a_thousand_feet() {
    let head_on = |miss_m: f64, alt_b: f32| {
        alerts(
            ac(0.0, 0.0, 200.0, 0.0, 10_000.0),
            ac(10_000.0, miss_m, -200.0, 0.0, alt_b),
        )
    };
    // Three nautical miles is 5,556 m: a pass at 5,000 m is a conflict, one at 6,500 m is not.
    assert_eq!(head_on(5_000.0, 10_000.0), 1);
    assert_eq!(head_on(6_500.0, 10_000.0), 0);
    // 500 ft apart is a conflict, 2,000 ft apart is not.
    assert_eq!(head_on(0.0, 10_500.0), 1);
    assert_eq!(head_on(0.0, 12_000.0), 0);
    // The minima hold at every altitude, low ones and below sea level included.
    for alt in [500.0, -1_000.0] {
        let low = alerts(
            ac(0.0, 0.0, 200.0, 0.0, alt),
            ac(10_000.0, 0.0, -200.0, 0.0, alt),
        );
        assert_eq!(low, 1, "at {alt} ft");
    }
}

// REQ: OA-DSP-027
#[test]
fn a_target_without_a_ground_speed_is_left_out_and_counted() {
    // Both at rest: no track, so no ground speed to give.
    let store = scene_store(
        ac(0.0, 0.0, 0.0, 0.0, 10_000.0),
        ac(100.0, 0.0, 0.0, 0.0, 10_000.0),
    );
    let mut r = replay();
    let mut ca = replay_ca_new(8, 600 * S).unwrap();
    replay_build(&mut r, &store, &Callsigns::default(), T0 + 10 * S, "T").unwrap();
    let n = targets_columns(&r.set).addr.len() as u64;
    assert_eq!(n, 2);
    let open = replay_ca_frame(&mut r, &mut ca, T0 + 10 * S).unwrap();
    assert_eq!((open, ca.left_out), (0, 2));
    replay_build(&mut r, &store, &Callsigns::default(), T0 + 11 * S, "T").unwrap();
    replay_ca_frame(&mut r, &mut ca, T0 + 11 * S).unwrap();
    assert_eq!(ca.left_out, 4);
}

// REQ: OA-DSP-027
#[test]
fn a_track_carries_its_position_velocity_altitude_rate_and_doubts() {
    let mut o = output_new(8);
    push(
        &mut o,
        T0,
        1,
        ORD,
        (100.0, 50.0),
        O_TICK | O_COAST | O_UNCERTAIN,
    );
    push_at(&mut o, T0, 2, ORD, (100.0, 50.0), 0.0, O_TICK);
    let last = o.flags.len() - 1;
    o.flags[last] &= !O_HAS_ALT;
    let store = store_with_meas(&o, &[meas(1, T0), meas(2, T0)]);
    let mut set = targets_new(4).unwrap();
    let proj = projection_new(ORD.0, ORD.1, 30.0, 800, 600, 0).unwrap();
    targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj,
        &mut set,
    );
    let c = targets_columns(&set);
    let by_addr = |a: u32| c.addr.iter().position(|&x| x == a).unwrap();
    let t1 = ca_track_of(&c, by_addr(1)).unwrap();
    assert_eq!(t1.addr, 1);
    assert!((t1.lat_deg - f64::from(ORD.0) * 1e-7).abs() < 1e-9);
    assert!((t1.lon_deg - f64::from(ORD.1) * 1e-7).abs() < 1e-9);
    assert!((t1.vel_east_mps - 100.0).abs() < 0.5, "{}", t1.vel_east_mps);
    assert!(
        (t1.vel_north_mps - 50.0).abs() < 0.5,
        "{}",
        t1.vel_north_mps
    );
    assert_eq!((t1.alt_ft, t1.vrate_fpm), (10_000.0, 0.0));
    assert!(t1.r95_m > 0.0);
    assert_eq!(t1.flags, F_COAST | F_UNCERTAIN);
    assert_eq!(t1.flags, 3);
    assert_eq!(t1.ground, AIRBORNE);
    // A track with neither: no flags, and an altitude and rate that are not numbers.
    let t2 = ca_track_of(&c, by_addr(2)).unwrap();
    assert_eq!(t2.flags, 0);
    assert!(t2.alt_ft.is_nan() && t2.vrate_fpm.is_nan());
    // Past the last target: nothing.
    assert!(ca_track_of(&c, 2).is_none());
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

/// A clip of two aircraft 40 km apart flying at each other at 250 kt, one report a second for
/// 200 s, and a snapshot of an empty model.
fn head_on_inputs(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    use oa_adsb::{encode_payload, reports_push, Reports, Row, ROW_EMPTY};
    let model = empty_model(Meta {
        nasr_effective: 0,
        cifp_cycle: 0,
        artcc: "SYNTHETIC".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    std::fs::create_dir_all(dir).unwrap();
    let snap = dir.join("m.snap");
    std::fs::write(&snap, oa_airspace::snapshot::encode(&model).unwrap()).unwrap();
    let mut file = Vec::new();
    for sec in 0..200i64 {
        let mut r = Reports::default();
        // 250 kt is 15,550 of 1e-7 degree of longitude a second here.
        for (addr, start, step) in [
            (0xF00001u32, -2_400_000, 15_550),
            (0xF00002, 2_400_000, -15_550),
        ] {
            let mut row: Row = ROW_EMPTY;
            row.time_ns = T0 + sec * S;
            row.icao = addr;
            row.lat_e7 = ORD.0 + (addr & 3) as i32 * 1_000;
            row.lon_e7 = ORD.1 + start + (sec as i32) * step;
            row.baro_alt_ft = 30_000;
            row.gs_dkt = 2_500;
            row.track_ddeg = if step > 0 { 900 } else { 2_700 };
            row.nic = 8;
            row.nac_p = 10;
            row.nac_v = 2;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
        }
        let mut payload = Vec::new();
        encode_payload(&mut payload, &r, 0, 2).unwrap();
        let mut buf = vec![0u8; payload.len() + 256];
        let n =
            oa_feed::encode_frame(&mut buf, 1, 0, sec as u64, T0 + sec * S, 0, &payload).unwrap();
        file.extend_from_slice(&buf[..n]);
    }
    let oaf = dir.join("clip.oaf");
    std::fs::write(&oaf, file).unwrap();
    (snap, oaf)
}

// REQ: OA-DSP-027
#[test]
fn the_command_runs_conflict_alert_and_reports_the_frames_with_an_alert() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("replay-ca");
    let _ = std::fs::remove_dir_all(&dir);
    let (snap, oaf) = head_on_inputs(&dir);
    let out = dir.join("out");
    let args: Vec<String> = [
        "--snapshot",
        snap.to_str().unwrap(),
        "--adsb",
        oaf.to_str().unwrap(),
        "--centre",
        "41.9786,-87.9048",
        "--range-nm",
        "30",
        "--size",
        "640x480",
        "--start",
        "1794772840",
        "--duration-s",
        "120",
        "--step-s",
        "20",
        "--warmup-s",
        "30",
        "--out-dir",
        out.to_str().unwrap(),
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let mut said = Vec::new();
    oa_scope_replay::cli::run(&args, &mut said).unwrap();
    let said = String::from_utf8(said).unwrap();
    // They meet near 155 s and the look-ahead is a minute: the alert opens near 75 s, so the
    // frames at 40 and 60 s have none and those at 80, 100, 120 and 140 s have one.
    assert!(
        said.contains(
            "ca       6 frames run; 4 frames with an alert open, at most 1 open at once; 0 target-frames left out"
        ),
        "{said}"
    );
}

/// One frame the way the run makes it: the targets, the conflict alert, the blocks with the tags,
/// the status line. Returns the alerts open and the colour of each text row.
fn tagged_frame(
    r: &mut Replay,
    ca: &mut oa_scope_replay::ca::ReplayCa,
    store: &RowStore,
    t: i64,
) -> u64 {
    let convert = replay_prepare(r, store, &Callsigns::default(), t);
    let open = replay_ca_cycle(r, ca, t);
    replay_build_prepared(
        r,
        &convert,
        t,
        "T",
        None,
        None,
        Some(&replay_ca_marks(ca, t)),
    )
    .unwrap();
    replay_ca_status(r, ca, t, open).unwrap();
    open
}

fn tag_rows(r: &Replay) -> Vec<(String, u8)> {
    texts(r)
        .into_iter()
        .zip(r.list.texts.colour.iter().copied())
        .filter(|(t, _)| oa_display::traffic::CA_TAGS.contains(&t.as_str()))
        .collect()
}

// REQ: OA-DSP-027, OA-DSP-101
#[test]
fn both_aircraft_of_a_conflict_pair_carry_a_red_ca_that_keeps_flashing() {
    let store = scene_store(
        ac(0.0, 0.0, 200.0, 0.0, 10_000.0),
        ac(10_000.0, 0.0, -200.0, 0.0, 10_000.0),
    );
    let mut r = replay();
    let mut ca = replay_ca_new(8, 600 * S).unwrap();
    // On the whole second the flash is in its on half: both tags are there, red.
    assert_eq!(tagged_frame(&mut r, &mut ca, &store, T0 + 10 * S), 1);
    // Both carry the one grade tag of the pair, here the warning (OA-CA-074).
    assert_eq!(
        tag_rows(&r),
        vec![("CA!!".to_string(), oa_display::palette::ALERT); 2]
    );
    assert_eq!(
        texts(&r)
            .iter()
            .filter(|t| *t == "CA ACTIVE, 1 ALERT")
            .count(),
        1
    );
    // Half a second later, in the off half, the unacknowledged tags are out and nothing else is:
    // the replay has no acknowledge input, so they are never solid. Their rows stay, blank.
    let on = texts(&r).len();
    tagged_frame(&mut r, &mut ca, &store, T0 + 10 * S + 500_000_000);
    assert!(tag_rows(&r).is_empty());
    assert_eq!(texts(&r).len(), on);
    assert_eq!(texts(&r).iter().filter(|t| *t == "    ").count(), 2);
    tagged_frame(&mut r, &mut ca, &store, T0 + 11 * S);
    assert_eq!(tag_rows(&r).len(), 2);
}

// REQ: OA-DSP-027, OA-DSP-101
#[test]
fn a_diverging_pair_carries_no_tag_and_the_frame_is_the_untagged_one() {
    let store = scene_store(
        ac(0.0, 0.0, -200.0, 0.0, 10_000.0),
        ac(10_000.0, 0.0, 200.0, 0.0, 10_000.0),
    );
    let mut r = replay();
    let mut ca = replay_ca_new(8, 600 * S).unwrap();
    assert_eq!(tagged_frame(&mut r, &mut ca, &store, T0 + 10 * S), 0);
    assert!(tag_rows(&r).is_empty());
    let tagged = texts(&r);
    // Built the old way, in two calls, the frame has the same rows.
    let mut r2 = replay();
    let mut ca2 = replay_ca_new(8, 600 * S).unwrap();
    replay_build(&mut r2, &store, &Callsigns::default(), T0 + 10 * S, "T").unwrap();
    replay_ca_frame(&mut r2, &mut ca2, T0 + 10 * S).unwrap();
    assert_eq!(texts(&r2), tagged);
}
