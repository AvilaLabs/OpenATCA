//! Tracker rows to targets, the frame chain over a map with no features, and the command line end
//! to end over a synthetic clip: same inputs, same hashes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{encode_payload, reports_push, Reports, Row, ROW_EMPTY};
use oa_airspace::model::{empty_model, Meta, Model};
use oa_display::core::palette;
use oa_display::project::projection_new;
use oa_display::raster::frame_digest;
use oa_display::traffic::{
    targets_clear, targets_columns, targets_len, targets_new, targets_refused, MEAS_AGE_99_PLUS,
    NO_ALT, NO_REACQ, NO_U16, NO_VRATE, T_COAST, T_CS_CONFLICT, T_IDENTITY_UNCONFIRMED,
    T_LOW_QUALITY, T_MEASUREMENT_AGE_UNKNOWN, T_MEASUREMENT_OLD, T_MOVE_UNCONFIRMED,
    T_RADAR_DISAGREES, T_TWO_AIRCRAFT, T_UNCERTAIN,
};
use oa_scope_replay::adapt::{callsigns_from_reports, row_columns, ColumnBuf};
use oa_scope_replay::adapt::{row_flags, row_vrate_fpm};
use oa_scope_replay::cli;
use oa_scope_replay::frame::{
    replay_build, replay_build_raw, replay_build_with_overlays, replay_new,
    replay_new_with_top_inset, replay_raster, ReplayConfig, ReplayError, ReplaySafety,
};
use oa_scope_replay::publication::Publisher;
use oa_scope_replay::raw::{RawObservationColumns, RAW_STALE_CUTOFF_NS};
use oa_scope_replay::rows::*;
use oa_scope_replay::store::*;
use oa_sha256::to_hex;
use oa_track::{
    output_new, TrackOutput, O_COAST, O_CODE_CONFLICT, O_HAS_ALT, O_IDENTITY_UNCONFIRMED,
    O_LOW_QUALITY, O_MOVE_UNCONFIRMED, O_RADARS_SPLIT, O_RADAR_DISAGREES, O_REACQUIRED, O_TICK,
    O_UNCERTAIN,
};

const ORD: (i32, i32) = (419_786_000, -879_048_000);
const S: i64 = 1_000_000_000;
const T0: i64 = 1_794_772_800 * S;

// REQ: OA-DSP-078
#[test]
fn replay_inset_constructor_preserves_default_and_builds_clipped_map_frame() {
    let cfg = frame_cfg();
    let default = replay_new(model(), &cfg).unwrap();
    let explicit_default =
        replay_new_with_top_inset(model(), &cfg, oa_display::scene::LEGEND_STRIP_PX).unwrap();
    assert_eq!(default.view, explicit_default.view);

    let mut inset = replay_new_with_top_inset(model(), &cfg, 160).unwrap();
    assert_eq!(inset.view.proj.top_inset, 160);
    assert_eq!(inset.view.proj.cy16, 320.0 * 16.0);
    let info = replay_build(
        &mut inset,
        &RowStore::default(),
        &Callsigns::default(),
        T0,
        "INSET TEST",
    )
    .unwrap();
    assert!(!info.stamp_clipped);
    let map_top = 160 * 16;
    let map_primitives = inset
        .list
        .lines
        .layer
        .iter()
        .chain(&inset.list.rects.layer)
        .chain(&inset.list.circles.layer)
        .chain(&inset.list.polylines.layer)
        .chain(&inset.list.texts.layer)
        .filter(|&&layer| layer <= 6)
        .count();
    assert!(
        map_primitives > 0,
        "synthetic model produced no map geometry"
    );
    for ((&layer, &y0), &y1) in inset
        .list
        .lines
        .layer
        .iter()
        .zip(&inset.list.lines.y0)
        .zip(&inset.list.lines.y1)
    {
        if layer <= 6 {
            assert!(
                y0 >= map_top && y1 >= map_top,
                "line crossed reserved header"
            );
        }
    }
    for ((&layer, &y0), &y1) in inset
        .list
        .rects
        .layer
        .iter()
        .zip(&inset.list.rects.y0)
        .zip(&inset.list.rects.y1)
    {
        if layer <= 6 {
            assert!(
                y0 >= map_top && y1 >= map_top,
                "rectangle crossed reserved header"
            );
        }
    }
    for (&layer, &y) in inset.list.circles.layer.iter().zip(&inset.list.circles.y) {
        if layer <= 6 {
            // Range circles deliberately extend beyond the viewport; the opaque reserved
            // backdrop clips their visible pixels rather than changing their geometry.
            assert!(y >= map_top, "circle centre crossed reserved header");
        }
    }
    for ((&layer, &start), &len) in inset
        .list
        .polylines
        .layer
        .iter()
        .zip(&inset.list.polylines.start)
        .zip(&inset.list.polylines.len)
    {
        if layer <= 6 {
            let start = usize::try_from(start).unwrap();
            let end = start.checked_add(usize::try_from(len).unwrap()).unwrap();
            assert!(
                inset
                    .list
                    .poly_y
                    .get(start..end)
                    .unwrap()
                    .iter()
                    .all(|&y| y >= map_top),
                "polyline crossed reserved header"
            );
        }
    }
    for (&layer, &y) in inset.list.texts.layer.iter().zip(&inset.list.texts.y) {
        if layer <= 6 {
            assert!(y >= map_top, "map text crossed reserved header");
        }
    }
    replay_raster(&mut inset).unwrap();
    assert_eq!(inset.buf.len(), oa_display::raster::frame_len(&inset.spec));
    let background = oa_display::palette::bytes_of(oa_display::palette::BACKGROUND).unwrap();
    for row in 104usize..160 {
        let start = row * inset.spec.stride as usize;
        let end = start + inset.spec.width as usize * 4;
        assert!(
            inset.buf[start..end]
                .chunks_exact(4)
                .all(|pixel| pixel == background),
            "map pixels crossed the reserved header at row {row}"
        );
    }

    assert!(matches!(
        replay_new_with_top_inset(model(), &cfg, oa_display::scene::LEGEND_STRIP_PX - 1),
        Err(ReplayError::Display(
            oa_display::list::DisplayError::BadView(_)
        ))
    ));
    let too_tall = ReplayConfig { height: 480, ..cfg };
    assert!(matches!(
        replay_new_with_top_inset(model(), &too_tall, 465),
        Err(ReplayError::Display(
            oa_display::list::DisplayError::BadView(_)
        ))
    ));
}

fn model() -> Model {
    empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [1; 32],
        cifp_sha256: [2; 32],
    })
}

/// One tracker row on every column of `o`.
#[allow(clippy::too_many_arguments)]
fn push(
    o: &mut TrackOutput,
    t_ns: i64,
    addr: u32,
    pos: (i32, i32),
    vel: (f32, f32),
    alt: f32,
    cov: [f32; 3],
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
    o.pos_cov_m2.push(cov);
    o.vel_cov_m2s2.push([1.0, 0.0, 1.0]);
    o.turn_rate_rps.push(0.0);
    o.alt_ft.push(alt);
    o.alt_var_ft2.push(100.0);
    o.vrate_fpm.push(0.0);
    o.vrate_var_fps2.push(1.0);
    o.mu_h.push([1.0, 0.0]);
    o.mu_v.push([1.0, 0.0]);
    o.flags.push(flags);
}

fn store_of(o: &TrackOutput) -> RowStore {
    let mut s = RowStore::default();
    let mut buf = ColumnBuf::default();
    let mut cols = row_columns(o, &mut buf);
    // The tracker's output has no measurement time: these tests are about other things, so each
    // row is taken as measured at its own time (fresh). OA-DSP-099 tests set their own.
    cols.meas_ns = Some(&o.t_ns);
    store_add(&mut s, &cols, i64::MIN).unwrap();
    assert_eq!(store_finish(&mut s), 0);
    s
}

/// The store of one tracker row of address 1 at `T0` measured at `meas_ns` (`None`: no column).
fn aged_store(meas_ns: Option<i64>, flags: u16) -> RowStore {
    let mut o = output_new(1);
    push(
        &mut o,
        T0,
        1,
        ORD,
        (0.0, 0.0),
        1000.0,
        COV,
        flags | O_HAS_ALT,
    );
    let mut s = RowStore::default();
    let mut buf = ColumnBuf::default();
    let mut cols = row_columns(&o, &mut buf);
    let m = [meas_ns.unwrap_or(0)];
    cols.meas_ns = meas_ns.map(|_| &m[..]);
    store_add(&mut s, &cols, i64::MIN).unwrap();
    assert_eq!(store_finish(&mut s), 0);
    s
}

/// The flags and the age shown by `store` at the frame time `at`.
fn marked_at(store: &RowStore, at: i64) -> (u16, u16) {
    let mut set = targets_new(2).unwrap();
    targets_at(
        store,
        &Callsigns::default(),
        at,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    let c = targets_columns(&set);
    (c.flags[0], c.meas_age_s[0])
}

/// The flags and the age shown for a row at `T0` whose newest measurement was `meas_ns`.
fn aged_flags(meas_ns: Option<i64>, flags: u16) -> (u16, u16) {
    let store = aged_store(meas_ns, flags);
    let mut set = targets_new(2).unwrap();
    let st = targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!((st.added, st.ended), (1, 0));
    let c = targets_columns(&set);
    (c.flags[0], c.meas_age_s[0])
}

fn proj() -> oa_display::project::Projection {
    projection_new(ORD.0, ORD.1, 30.0, 800, 600, 0).unwrap()
}

fn calls(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

const COV: [f32; 3] = [100.0, 0.0, 100.0];

// REQ: OA-DSP-043
#[test]
fn a_velocity_becomes_ground_speed_and_track() {
    // 100 m/s is 194.4 knots.
    assert_eq!(velocity_of(100.0, 0.0), (1944, 900));
    assert_eq!(velocity_of(0.0, 100.0), (1944, 0));
    assert_eq!(velocity_of(-100.0, 0.0), (1944, 2700));
    assert_eq!(velocity_of(0.0, -100.0), (1944, 1800));
    // Just west of north is still near 360, never 3600.
    let (_, trk) = velocity_of(-0.001, 100.0);
    assert!(trk == 0 || trk > 3590, "{trk}");
    // Standing still has a speed and no track to draw a leader along.
    assert_eq!(velocity_of(0.0, 0.0), (0, NO_U16));
    assert_eq!(velocity_of(f32::NAN, 1.0), (NO_U16, NO_U16));
    assert_eq!(velocity_of(1.0, f32::INFINITY), (NO_U16, NO_U16));
    let (gs, _) = velocity_of(1e9, 0.0);
    assert!(gs < NO_U16, "a huge speed never reads as absent");
}

// REQ: OA-DSP-043
#[test]
fn row_flags_altitude_and_radius_map_to_the_target() {
    let mut o = output_new(16);
    push(
        &mut o,
        T0,
        7,
        ORD,
        (100.0, 0.0),
        35_000.4,
        COV,
        O_HAS_ALT | O_TICK,
    );
    push(
        &mut o,
        T0 + S,
        8,
        ORD,
        (0.0, 0.0),
        f32::NAN,
        [4.0e6, 0.0, 4.0e6],
        O_COAST | O_UNCERTAIN,
    );
    let store = store_of(&o);
    let mut set = targets_new(8).unwrap();
    let c = Callsigns::default();
    let st = targets_at(&store, &c, T0 + S, &DEFAULT_CONVERT, &proj(), &mut set);
    assert_eq!((st.added, st.ended, st.off_map), (2, 0, 0));
    // Address order: 7 then 8.
    assert_eq!(targets_columns(&set).addr, vec![7, 8]);
    assert_eq!(
        (
            targets_columns(&set).gs_dkt[0],
            targets_columns(&set).track_ddeg[0]
        ),
        (1944, 900)
    );
    assert_eq!(targets_columns(&set).alt_ft[0], 35_000);
    assert_eq!(targets_columns(&set).flags[0], 0);
    assert_eq!(
        targets_columns(&set).alt_ft[1],
        NO_ALT,
        "no altitude flag, no altitude"
    );
    assert_eq!(targets_columns(&set).flags[1], T_COAST | T_UNCERTAIN);
    // 95% radius of a covariance of 100 m^2 per axis: sqrt(5.991 * 100).
    assert!(
        (f64::from(targets_columns(&set).r95_m[0]) - 24.48).abs() < 0.05,
        "{}",
        targets_columns(&set).r95_m[0]
    );
    assert!(targets_columns(&set).r95_m[1] > 4000.0);
    assert_eq!(targets_columns(&set).reacq_age_s, vec![NO_REACQ, NO_REACQ]);
    // A row with the altitude flag but a NaN altitude shows no altitude either.
    let mut o = output_new(2);
    push(&mut o, T0, 9, ORD, (1.0, 1.0), f32::NAN, COV, O_HAS_ALT);
    let mut set = targets_new(2).unwrap();
    targets_at(&store_of(&o), &c, T0, &DEFAULT_CONVERT, &proj(), &mut set);
    assert_eq!(targets_columns(&set).alt_ft, vec![NO_ALT]);
}

// REQ: OA-DSP-043
#[test]
fn radar_disagreement_survives_tracker_row_adapter_and_is_visible_in_frame() {
    let mut o = output_new(2);
    push(
        &mut o,
        T0,
        1,
        ORD,
        (0.0, 0.0),
        f32::NAN,
        COV,
        O_TICK | O_RADAR_DISAGREES,
    );
    push(
        &mut o,
        T0,
        2,
        (ORD.0 + 100, ORD.1 + 100),
        (0.0, 0.0),
        f32::NAN,
        COV,
        O_TICK,
    );
    let store = store_of(&o);
    let mut replay = replay_new(model(), &frame_cfg()).unwrap();
    let info = replay_build(
        &mut replay,
        &store,
        &Callsigns::default(),
        T0,
        "RADAR DISAGREEMENT",
    )
    .unwrap();

    assert_eq!(info.traffic.drawn, 2);
    let shown = targets_columns(&replay.set);
    assert_eq!(shown.addr, &[1, 2]);
    assert_eq!(shown.flags, &[T_RADAR_DISAGREES, 0]);
    assert_eq!(
        shown.flags[0] & T_UNCERTAIN,
        0,
        "disagreement is not relabelled as position uncertainty"
    );

    replay_raster(&mut replay).unwrap();
    let texts: Vec<&str> = (0..replay.list.texts.x.len())
        .map(|i| {
            let start = replay.list.texts.start[i] as usize;
            let end = start + replay.list.texts.len[i] as usize;
            &replay.list.text[start..end]
        })
        .collect();
    assert_eq!(texts.iter().filter(|&&text| text == "RADAR?").count(), 1);
}

#[test]
fn tracker_observed_mode_a_flows_through_normal_scope_address_rows_with_age() {
    let mut o = output_new(2);
    push(&mut o, T0, 0xabc123, ORD, (1.0, 1.0), 10_000.0, COV, O_TICK);
    o.ident[0] = 0o1234;
    o.ident_ns[0] = T0 - 5 * S;
    let store = store_of(&o);
    let mut set = targets_new(2).unwrap();
    let stats = targets_at(
        &store,
        &Callsigns::default(),
        T0 + 2 * S,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!(stats.added, 1);
    let shown = targets_columns(&set);
    assert_eq!(shown.ident, [0o1234]);
    assert_eq!(shown.ident_age_s, [7]);
    assert_eq!(shown.ident_state, [oa_display::traffic::IDENT_OBSERVED]);
}

// REQ: OA-DSP-043
#[test]
fn a_frame_uses_only_rows_up_to_its_time_and_drops_ended_tracks() {
    let mut o = output_new(16);
    for k in 0..5 {
        push(
            &mut o,
            T0 + k * S,
            1,
            (ORD.0 + k as i32 * 1000, ORD.1),
            (0.0, 50.0),
            0.0,
            COV,
            0,
        );
    }
    let store = store_of(&o);
    let c = Callsigns::default();
    let mut set = targets_new(4).unwrap();
    // Half a second after row 2: row 2, not the later ones.
    targets_at(
        &store,
        &c,
        T0 + 2 * S + S / 2,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!(targets_columns(&set).lat_e7, vec![ORD.0 + 2000]);
    // Before the first row: nothing, and it is not an ended track.
    let mut set = targets_new(4).unwrap();
    let st = targets_at(&store, &c, T0 - S, &DEFAULT_CONVERT, &proj(), &mut set);
    assert_eq!((targets_len(&set), st.ended), (0, 0));
    // Longer than the stale time after the last row: the track has ended.
    let mut set = targets_new(4).unwrap();
    let st = targets_at(
        &store,
        &c,
        T0 + 4 * S + 4 * S,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!((targets_len(&set), st.ended), (0, 1));
    // Exactly at the stale time it is still shown.
    let mut set = targets_new(4).unwrap();
    targets_at(
        &store,
        &c,
        T0 + 4 * S + 3 * S,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!(targets_len(&set), 1);
}

// REQ: OA-DSP-043
#[test]
fn replay_frame_expires_only_the_silent_track_and_restores_it_on_a_new_row() {
    const A: u32 = 101;
    const B: u32 = 202;
    let mut o = output_new(8);
    push(&mut o, T0, A, ORD, (0.0, 50.0), 0.0, COV, 0);
    push(
        &mut o,
        T0,
        B,
        (ORD.0 + 10_000, ORD.1),
        (0.0, 50.0),
        0.0,
        COV,
        0,
    );
    // B continues updating while A is silent.
    push(
        &mut o,
        T0 + 3 * S,
        B,
        (ORD.0 + 13_000, ORD.1),
        (0.0, 50.0),
        0.0,
        COV,
        0,
    );
    // A becomes a real target again only when its own new row arrives.
    push(
        &mut o,
        T0 + 4 * S,
        A,
        (ORD.0 + 4_000, ORD.1),
        (0.0, 50.0),
        0.0,
        COV,
        0,
    );
    push(
        &mut o,
        T0 + 4 * S,
        B,
        (ORD.0 + 14_000, ORD.1),
        (0.0, 50.0),
        0.0,
        COV,
        0,
    );
    let store = store_of(&o);
    let mut replay = replay_new(model(), &frame_cfg()).unwrap();
    let build = |r: &mut oa_scope_replay::frame::Replay, at: i64| {
        replay_build(r, &store, &Callsigns::default(), at, "SYNTH").unwrap()
    };

    // At the documented inclusive boundary, A is still present (age == stale_ns).
    let boundary = build(&mut replay, T0 + 3 * S);
    assert_eq!(boundary.convert.added, 2);
    assert_eq!(targets_columns(&replay.set).addr, &[A, B]);

    // One nanosecond later, B remains current on its update while A expires alone.
    let expired = build(&mut replay, T0 + 3 * S + 1);
    assert_eq!((expired.convert.added, expired.convert.ended), (1, 1));
    assert_eq!(targets_columns(&replay.set).addr, &[B]);

    // A's later row restores it through the ordinary replay conversion and drawing path.
    let recovered = build(&mut replay, T0 + 4 * S);
    assert_eq!(recovered.convert.added, 2);
    assert_eq!(targets_columns(&replay.set).addr, &[A, B]);
}

// REQ: OA-DSP-043
#[test]
fn the_trail_takes_rows_a_step_apart_and_stops_at_the_start_of_the_track() {
    let mut o = output_new(64);
    for k in 0..=20 {
        push(
            &mut o,
            T0 + k * S,
            1,
            (ORD.0, ORD.1 + k as i32 * 1000),
            (0.0, 0.0),
            0.0,
            COV,
            O_TICK,
        );
    }
    let store = store_of(&o);
    let c = Callsigns::default();
    let cfg = ConvertConfig {
        trail_n: 3,
        trail_step_ns: 5 * S,
        ..DEFAULT_CONVERT
    };
    let mut set = targets_new(2).unwrap();
    targets_at(&store, &c, T0 + 20 * S, &cfg, &proj(), &mut set);
    assert_eq!(targets_columns(&set).trail_len, vec![3]);
    assert_eq!(
        &targets_columns(&set).trail_lon_e7[..3],
        &[ORD.1 + 15_000, ORD.1 + 10_000, ORD.1 + 5_000]
    );
    // Ten seconds in, two steps back have rows; at six seconds, one.
    let mut set = targets_new(2).unwrap();
    targets_at(&store, &c, T0 + 10 * S, &cfg, &proj(), &mut set);
    assert_eq!(targets_columns(&set).trail_len, vec![2]);
    let mut set = targets_new(2).unwrap();
    targets_at(&store, &c, T0 + 6 * S, &cfg, &proj(), &mut set);
    assert_eq!(targets_columns(&set).trail_len, vec![1]);
    assert_eq!(targets_columns(&set).trail_lon_e7[0], ORD.1 + 1_000);
}

// REQ: OA-DSP-043
#[test]
fn reacquired_age_counts_from_the_flagged_row_inside_the_window() {
    let mut o = output_new(64);
    for k in 0..=30 {
        let f = if k == 10 { O_REACQUIRED } else { 0 };
        push(&mut o, T0 + k * S, 1, ORD, (0.0, 0.0), 0.0, COV, f);
    }
    let store = store_of(&o);
    let c = Callsigns::default();
    let at = |t: i64, win: u16| {
        let cfg = ConvertConfig {
            reacq_window_s: win,
            ..DEFAULT_CONVERT
        };
        let mut set = targets_new(2).unwrap();
        targets_at(&store, &c, T0 + t * S, &cfg, &proj(), &mut set);
        targets_columns(&set).reacq_age_s[0]
    };
    assert_eq!(at(9, 10), NO_REACQ, "not yet");
    assert_eq!(at(10, 10), 0);
    assert_eq!(at(14, 10), 4);
    assert_eq!(at(20, 10), 10, "the window includes its last second");
    assert_eq!(at(21, 10), NO_REACQ);
    assert_eq!(at(25, 30), 15);
}

// REQ: OA-DSP-043
#[test]
fn callsigns_are_the_newest_heard_by_the_time_of_the_frame() {
    let mut r = Reports::default();
    for (t, icao, cs) in [
        (5, 1, "AAL1"),
        (9, 1, "AAL1"),
        (20, 1, "AAL2"),
        (7, 2, ""),
        (8, 2, "DAL9"),
    ] {
        let mut row: Row = ROW_EMPTY;
        row.time_ns = T0 + t * S;
        row.icao = icao;
        row.callsign = calls(cs);
        reports_push(&mut r, &row);
    }
    let (c, st) = callsigns_from_reports(&r).unwrap();
    assert_eq!(callsign_changes(&c, 1), 2, "a repeat is not a change");
    assert_eq!((st.reports_in, st.empty, st.conflicts), (5, 1, 0));
    let at = |addr: u32, t: i64| callsign_at(&c, addr, T0 + t * S);
    assert_eq!(at(1, 4).callsign, [0; 8], "never from the future");
    assert_eq!(at(1, 5).callsign, calls("AAL1"));
    assert_eq!(at(1, 19).callsign, calls("AAL1"));
    assert_eq!(at(1, 20).callsign, calls("AAL2"));
    assert_eq!(at(2, 7).callsign, [0; 8], "an empty callsign is not heard");
    assert_eq!(at(2, 9).callsign, calls("DAL9"));
    assert_eq!(at(3, 0).callsign, [0; 8]);
    assert!(!at(1, 20).conflict);
}

// REQ: OA-DSP-043
#[test]
fn off_map_targets_do_not_use_capacity_and_a_full_set_counts_its_refusals() {
    let mut o = output_new(16);
    for addr in 1..=4u32 {
        push(&mut o, T0, addr, ORD, (0.0, 0.0), 0.0, COV, 0);
    }
    push(
        &mut o,
        T0,
        9,
        (ORD.0 + 100_000_000, ORD.1),
        (0.0, 0.0),
        0.0,
        COV,
        0,
    );
    let store = store_of(&o);
    let mut set = targets_new(3).unwrap();
    let st = targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!((st.added, st.off_map), (3, 1));
    assert_eq!(
        targets_refused(&set),
        1,
        "the fourth on-map target was refused and counted"
    );
    assert_eq!(targets_columns(&set).addr, vec![1, 2, 3]);
}

fn frame_cfg() -> ReplayConfig {
    frame_cfg_with(oa_display::traffic::DEFAULT_STYLE)
}

fn frame_cfg_with(style: oa_display::traffic::TrafficStyle) -> ReplayConfig {
    ReplayConfig {
        centre_lat_e7: ORD.0,
        centre_lon_e7: ORD.1,
        range_nm: 30.0,
        width: 640,
        height: 480,
        max_targets: 8,
        style,
        convert: DEFAULT_CONVERT,
    }
}

/// Three synthetic targets: steady, coasting and uncertain, then reacquired.
fn synthetic_store() -> RowStore {
    let mut o = output_new(256);
    for k in 0..30i64 {
        let kk = k as i32;
        push(
            &mut o,
            T0 + k * S,
            1,
            (ORD.0, ORD.1 - 60_000 + kk * 2_000),
            (120.0, 0.0),
            11_000.0,
            COV,
            O_HAS_ALT | O_TICK,
        );
        let f = if k >= 15 { O_COAST | O_UNCERTAIN } else { 0 };
        push(
            &mut o,
            T0 + k * S,
            2,
            (ORD.0 + 80_000, ORD.1 + 90_000 - kk * 1_000),
            (-60.0, -20.0),
            f32::NAN,
            if k >= 15 { [9.0e5, 0.0, 9.0e5] } else { COV },
            f | O_TICK,
        );
        let r = if k == 20 { O_REACQUIRED } else { 0 };
        push(
            &mut o,
            T0 + k * S,
            3,
            (ORD.0 - 90_000, ORD.1 + kk * 500),
            (30.0, 10.0),
            2_000.0,
            COV,
            O_HAS_ALT | O_TICK | r,
        );
    }
    store_of(&o)
}

fn hash_at(r: &mut oa_scope_replay::frame::Replay, store: &RowStore, t: i64) -> String {
    let stamp = cli::stamp_of(t);
    replay_build(r, store, &Callsigns::default(), t, &stamp).unwrap();
    replay_raster(r).unwrap();
    to_hex(&frame_digest(&r.spec, &r.buf).unwrap())
}

// REQ: OA-DSP-044
#[test]
fn replayed_frames_are_the_same_in_every_run_and_do_not_depend_on_earlier_frames() {
    let store = synthetic_store();
    let times = [T0 + 5 * S, T0 + 17 * S, T0 + 22 * S, T0 + 5 * S];
    let mut a = replay_new(model(), &frame_cfg()).unwrap();
    let first: Vec<String> = times.iter().map(|&t| hash_at(&mut a, &store, t)).collect();
    let mut b = replay_new(model(), &frame_cfg()).unwrap();
    let second: Vec<String> = times.iter().map(|&t| hash_at(&mut b, &store, t)).collect();
    assert_eq!(first, second);
    assert_eq!(
        first[0], first[3],
        "frame 0 again after others is identical"
    );
    assert_ne!(first[0], first[1]);
    assert_ne!(first[1], first[2]);
    // The golden hash of one frame: three targets, one coasting and uncertain, one reacquired.
    // The renderer-derived 19px legend pitch shifts the five furniture row anchors from
    // 8/26/44/62/80 to 8/27/46/65/84; repeat-order equality above remains unchanged.
    assert_eq!(first[2], GOLDEN, "the replay frame changed");
}

// The default style marks the three targets (no ownership entry), and with the mark off the frame
// is the one it was before the mark became the default.
#[test]
fn the_unknown_ownership_mark_is_the_only_change_to_the_golden_frame() {
    let store = synthetic_store();
    let unmarked_style = oa_display::traffic::TrafficStyle {
        unknown_mark: false,
        ..oa_display::traffic::DEFAULT_STYLE
    };
    let mut a = replay_new(model(), &frame_cfg()).unwrap();
    assert_eq!(hash_at(&mut a, &store, T0 + 22 * S), GOLDEN);
    let mut b = replay_new(model(), &frame_cfg_with(unmarked_style)).unwrap();
    let unmarked = hash_at(&mut b, &store, T0 + 22 * S);
    assert_eq!(unmarked, GOLDEN_UNMARKED);
    assert_ne!(unmarked, GOLDEN);
}

// The legend without its developer readouts (the HIDDEN row), the renderer-derived pitch and the
// block text bind these pixels. The hash changed when the block gained the vertical trend: target 2 (no altitude, so no known
// rate) now draws "---? 12" where it drew "--- 12"; targets 1 and 3 have a known level rate and
// draw "110 23" and "020 06" as before.
// It changed again when the HIDDEN row went behind `--diagnostics`: the frame is the controller
// frame, the same targets and furniture without that row.
// And again when line 3 of the block became the computer ID and the ground speed in whole knots.
// And again when the velocity vector went off by default and each block got its leader line.
// And again when the default style began to mark blocks of unknown ownership (the three targets
// have no ownership entry); GOLDEN_UNMARKED is the frame without the mark, as it was.
const GOLDEN: &str = "fa20b8f1314811bc04d876fa3adaf944c712ba5abd222031f8b66b41ea36f56b";
const GOLDEN_UNMARKED: &str = "e7905d36b0921df7d60b8eab5a5698aa53a4029adb58ee4c828572914c46c708";

// REQ: OA-DSP-072
#[test]
fn raw_fallback_is_as_of_finite_and_visibly_bypasses_tracker_rows() {
    let times = [
        T0 + 5 * S,
        T0,
        T0 + 2 * S,
        T0 + 6 * S,
        T0 + S,
        T0 + 6 * S,
        T0 + 6 * S,
        T0 + 5 * S,
    ];
    let addresses = [1, 11, 11, 11, 22, 22, 33, 44];
    // Address 1 arrives first but its observed position is south of the map.
    let latitudes = [
        ORD.0 - 40_000_000,
        ORD.0,
        ORD.0 + 500,
        ORD.0 + 900,
        ORD.0,
        ORD.0,
        ORD.0,
        ORD.0,
    ];
    let longitudes = [
        ORD.1,
        ORD.1,
        ORD.1 + 700,
        ORD.1 + 900,
        ORD.1,
        ORD.1,
        ORD.1,
        ORD.1,
    ];
    let altitudes = [24_000; 8];
    let speeds = [NO_U16; 8];
    let tracks = [NO_U16; 8];
    let observations = RawObservationColumns {
        t_ns: &times,
        addr: &addresses,
        lat_e7: &latitudes,
        lon_e7: &longitudes,
        alt_ft: &altitudes,
        gs_dkt: &speeds,
        track_ddeg: &tracks,
    };
    let cfg = ReplayConfig {
        max_targets: 1,
        ..frame_cfg()
    };
    let mut replay = replay_new(model(), &cfg).unwrap();
    let as_of = T0 + 5 * S;
    let (info, raw) = replay_build_raw(&mut replay, &observations, as_of, "RAW TEST").unwrap();

    assert_eq!(
        RAW_STALE_CUTOFF_NS,
        3 * S,
        "the raw-only freshness limit is finite and fixed"
    );
    assert_eq!(raw.observations_in, 8);
    assert_eq!(raw.future_observations, 3);
    assert_eq!(raw.future_only_addresses, 1);
    assert_eq!(raw.stale_addresses, 1);
    assert_eq!(raw.off_map_positions, 1);
    assert_eq!(raw.targets_admitted, 1);
    assert_eq!(raw.refused_capacity, 1);
    assert_eq!((info.traffic.drawn, info.refused), (1, 1));
    let shown = targets_columns(&replay.set);
    assert_eq!(shown.addr, &[11]);
    assert_eq!(
        (shown.lat_e7[0], shown.lon_e7[0]),
        (ORD.0 + 500, ORD.1 + 700)
    );
    assert_ne!(shown.flags[0] & T_COAST, T_COAST);
    assert_eq!(shown.flags[0] & T_UNCERTAIN, T_UNCERTAIN);
    assert!(shown.callsign[0].iter().all(|&b| b == 0));
    assert!(shown.r95_m[0].is_nan());

    replay_raster(&mut replay).unwrap();
    let texts: Vec<&str> = (0..replay.list.texts.x.len())
        .map(|i| {
            let (start, len) = (
                replay.list.texts.start[i] as usize,
                replay.list.texts.len[i] as usize,
            );
            &replay.list.text[start..start + len]
        })
        .collect();
    assert!(texts.contains(&"RAW SURVEILLANCE ONLY"));
    let alert_pixel = palette::PALETTE[usize::from(palette::ALERT)].to_le_bytes();
    assert!(
        replay
            .buf
            .chunks_exact(replay.spec.stride as usize)
            .skip(10)
            .take(16)
            .flat_map(|line| line.chunks_exact(4))
            .any(|pixel| pixel == alert_pixel),
        "the raw-only banner is rasterized in the alert color"
    );

    let bad_times = [T0, T0 + S];
    let bad_addresses = [12, 11];
    let bad_positions = [ORD.0; 2];
    let bad_longitudes = [ORD.1; 2];
    let bad_altitudes = [24_000; 2];
    let bad_speeds = [NO_U16; 2];
    let bad_tracks = [NO_U16; 2];
    let invalid = RawObservationColumns {
        t_ns: &bad_times,
        addr: &bad_addresses,
        lat_e7: &bad_positions,
        lon_e7: &bad_longitudes,
        alt_ft: &bad_altitudes,
        gs_dkt: &bad_speeds,
        track_ddeg: &bad_tracks,
    };
    assert!(replay_build_raw(&mut replay, &invalid, as_of, "BAD").is_err());
    assert!(replay_raster(&mut replay).is_err());

    replay_build_raw(&mut replay, &observations, as_of, "RAW TEST").unwrap();
    replay_raster(&mut replay).unwrap();
    let full_spec = replay.spec;
    for (width, height) in [(20, full_spec.height), (full_spec.width, 20)] {
        replay.spec.width = width;
        replay.spec.height = height;
        assert!(matches!(
            replay_build_raw(&mut replay, &observations, as_of, "SMALL"),
            Err(ReplayError::RawBannerDoesNotFit { .. })
        ));
        replay.spec = full_spec;
        assert!(replay_raster(&mut replay).is_err());
        replay_build_raw(&mut replay, &observations, as_of, "RAW TEST").unwrap();
        replay_raster(&mut replay).unwrap();
    }
}

// REQ: OA-DSP-072
#[test]
fn raw_fallback_refuses_conflicting_latest_timestamp_and_collapses_duplicates() {
    let times = [T0, T0 + S, T0 + S];
    let addresses = [7, 7, 7];
    let latitudes = [ORD.0, ORD.0 + 1, ORD.0 + 2];
    let longitudes = [ORD.1, ORD.1, ORD.1];
    let altitudes = [24_000; 3];
    let speeds = [NO_U16; 3];
    let tracks = [NO_U16; 3];
    let conflicting = RawObservationColumns {
        t_ns: &times,
        addr: &addresses,
        lat_e7: &latitudes,
        lon_e7: &longitudes,
        alt_ft: &altitudes,
        gs_dkt: &speeds,
        track_ddeg: &tracks,
    };
    let mut replay = replay_new(model(), &frame_cfg()).unwrap();
    let (_, first) = replay_build_raw(&mut replay, &conflicting, T0 + S, "RAW").unwrap();
    assert_eq!(first.conflicting_timestamps, 1);
    assert_eq!(first.targets_admitted, 0);
    assert!(targets_columns(&replay.set).addr.is_empty());

    let reversed_latitudes = [ORD.0, ORD.0 + 2, ORD.0 + 1];
    let reversed = RawObservationColumns {
        lat_e7: &reversed_latitudes,
        ..conflicting
    };
    let (_, reverse) = replay_build_raw(&mut replay, &reversed, T0 + S, "RAW").unwrap();
    assert_eq!(reverse.conflicting_timestamps, first.conflicting_timestamps);
    assert_eq!(reverse.targets_admitted, first.targets_admitted);
    assert!(targets_columns(&replay.set).addr.is_empty());

    let duplicate_latitudes = [ORD.0, ORD.0 + 1, ORD.0 + 1];
    let duplicate = RawObservationColumns {
        lat_e7: &duplicate_latitudes,
        ..conflicting
    };
    let (_, exact) = replay_build_raw(&mut replay, &duplicate, T0 + S, "RAW").unwrap();
    assert_eq!(exact.conflicting_timestamps, 0);
    assert_eq!(exact.targets_admitted, 1);
    assert_eq!(targets_columns(&replay.set).lat_e7, &[ORD.0 + 1]);
}

// REQ: OA-DSP-044, OA-DSP-047
#[test]
fn a_replay_frame_marks_current_positions_separately_from_drawn_targets() {
    let store = synthetic_store();
    let mut r = replay_new(model(), &frame_cfg()).unwrap();
    let t = T0 + 22 * S;
    let info = replay_build(&mut r, &store, &Callsigns::default(), t, "STAMP").unwrap();
    assert_eq!(info.traffic.drawn, 3);
    assert_eq!(
        (
            info.traffic.coasting,
            info.traffic.uncertain,
            info.traffic.reacquired
        ),
        (1, 1, 1)
    );
    let texts: Vec<&str> = (0..r.list.texts.x.len())
        .map(|i| {
            let (s, n) = (r.list.texts.start[i] as usize, r.list.texts.len[i] as usize);
            &r.list.text[s..s + n]
        })
        .collect();
    assert!(texts.contains(&"STAMP  CURRENT POSITIONS 3 / DRAWN 3"));
    assert!(texts.contains(&"CST UNC"));
    assert!(texts.contains(&"REACQ"));
    // A capacity of two: the third is refused, counted and said on the frame.
    let cfg = ReplayConfig {
        max_targets: 2,
        ..frame_cfg()
    };
    let mut r = replay_new(model(), &cfg).unwrap();
    let info = replay_build(&mut r, &store, &Callsigns::default(), t, "STAMP").unwrap();
    assert_eq!((info.traffic.drawn, info.refused), (2, 1));
    assert!((0..r.list.texts.x.len()).any(|i| {
        let (s, n) = (r.list.texts.start[i] as usize, r.list.texts.len[i] as usize);
        &r.list.text[s..s + n] == "STAMP  CURRENT POSITIONS 3 / DRAWN 2"
    }));
    assert!((0..r.list.texts.x.len()).any(|i| {
        let (s, n) = (r.list.texts.start[i] as usize, r.list.texts.len[i] as usize);
        r.list.text[s..s + n].starts_with("TARGETS NOT DRAWN - REPORT TO TECHNICIAN: 1")
    }));
}

// REQ: OA-DSP-063, OA-DSP-064
#[test]
fn safety_overlay_keeps_each_feed_outage_independent_of_track_freshness() {
    use oa_display::safety::{FeedState, FeedStatus};
    use oa_safety::inhibit::inhibits_new;
    use oa_safety::net::{state_report, state_table_new, NetReport, NETS};

    let mut states = state_table_new(30 * S, S).unwrap();
    for net in NETS {
        state_report(&mut states, net, NetReport::Running, T0, T0).unwrap();
    }
    let inhibits = inhibits_new();
    let feeds = [
        FeedStatus {
            name: *b"RADAR1\0\0",
            state: FeedState::Live,
        },
        FeedStatus {
            name: *b"ADSB\0\0\0\0",
            state: FeedState::Lost { age_ms: 12_000 },
        },
    ];
    let mut replay = replay_new(model(), &frame_cfg()).unwrap();
    let safety = ReplaySafety {
        states: &states,
        inhibits: &inhibits,
        feeds: &feeds,
        newest_track_ns: Some(T0),
        frozen_limit_ns: 5 * S,
        use_reserved_status_header: false,
        traffic_block_policies: None,
        probe: oa_display::core::safety::ProbeBanner::default(),
        ca_inhibited: &[],
        ca_r95_clamped: &[],
    };
    replay_build_with_overlays(
        &mut replay,
        &RowStore::default(),
        &Callsigns::default(),
        T0 + 6 * S,
        "SYNTH",
        Some(&safety),
        None,
    )
    .unwrap();
    let texts: Vec<&str> = (0..replay.list.texts.x.len())
        .map(|i| {
            let (start, len) = (
                replay.list.texts.start[i] as usize,
                replay.list.texts.len[i] as usize,
            );
            &replay.list.text[start..start + len]
        })
        .collect();
    assert!(texts.iter().any(|s| s.starts_with("PICTURE FROZEN")));
    assert!(texts.iter().any(|s| s.starts_with("FEED ADSB LOST")));
    assert!(!texts.iter().any(|s| s.starts_with("FEED RADAR1")));
}

fn tmp(name: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

/// A clip of three aircraft flying east at 250 knots from near Chicago, one report a second for
/// 150 s, in one frame a second like a real clip; and its snapshot.
fn write_inputs(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let snap = dir.join("m.snap");
    std::fs::write(&snap, oa_airspace::snapshot::encode(&model()).unwrap()).unwrap();
    let oaf = dir.join("clip.oaf");
    let mut file = Vec::new();
    for sec in 0..150i64 {
        let mut r = Reports::default();
        for (k, addr) in [0xA00001u32, 0xA00002, 0xA00003].into_iter().enumerate() {
            let mut row: Row = ROW_EMPTY;
            row.time_ns = T0 + sec * S;
            row.icao = addr;
            row.lat_e7 = ORD.0 + 200_000 * k as i32;
            // 250 kt is 0.1286 km/s east: 0.00157 degree of longitude a second at this latitude.
            row.lon_e7 = ORD.1 - 1_000_000 + (sec as i32) * 15_700;
            row.baro_alt_ft = 10_000 + 1_000 * k as i32;
            row.gs_dkt = 2_500;
            row.track_ddeg = 900;
            row.callsign = calls(["UAL1", "DAL2", "N3"][k]);
            row.nic = 8;
            row.nac_p = 10;
            row.nac_v = 2;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
        }
        let mut payload = Vec::new();
        encode_payload(&mut payload, &r, 0, 3).unwrap();
        let mut buf = vec![0u8; payload.len() + 256];
        let n =
            oa_feed::encode_frame(&mut buf, 1, 0, sec as u64, T0 + sec * S, 0, &payload).unwrap();
        file.extend_from_slice(&buf[..n]);
    }
    std::fs::write(&oaf, file).unwrap();
    (snap, oaf)
}

fn cli_args(
    snap: &std::path::Path,
    oaf: &std::path::Path,
    out: &std::path::Path,
    extra: &[&str],
) -> Vec<String> {
    let mut v = args(&[
        "--snapshot",
        snap.to_str().unwrap(),
        "--adsb",
        oaf.to_str().unwrap(),
        "--centre",
        "41.9786,-87.9048",
        "--range-nm",
        "30",
        "--size",
        "320x240",
        "--start",
        "1794772920",
        "--duration-s",
        "4",
        "--step-s",
        "1",
        "--warmup-s",
        "100",
        "--out-dir",
        out.to_str().unwrap(),
    ]);
    v.extend(extra.iter().map(|s| (*s).to_string()));
    v
}

// REQ: OA-DSP-044, OA-SEAL-014
#[test]
fn the_command_writes_one_ppm_a_step_and_a_hashes_file_that_repeats() {
    let dir = tmp("replay-cli");
    let (snap, oaf) = write_inputs(&dir);
    let (o1, o2, o3) = (dir.join("a"), dir.join("b"), dir.join("c"));
    let mut said = Vec::new();
    cli::run(&cli_args(&snap, &oaf, &o1, &[]), &mut said).unwrap();
    let said = String::from_utf8(said).unwrap();
    assert!(
        said.contains("window   2026-11-15T20:02:00Z for 4 frames"),
        "{said}"
    );
    assert!(said.contains("rows lost"), "{said}");
    // The clip line says how many frames and rows were left out for a sealed window.
    assert!(
        said.contains("0 frames and rows in a sealed window dropped"),
        "{said}"
    );
    assert!(
        said.contains("loss     none"),
        "a clean run says so: {said}"
    );
    for line in [
        "clip     ",
        "adsb     ",
        "rows     ",
        "calls    ",
        "targets  ",
    ] {
        assert!(said.contains(line), "{line:?} missing from {said}");
    }
    let h1 = std::fs::read_to_string(o1.join("hashes.txt")).unwrap();
    let lines: Vec<&str> = h1.lines().collect();
    assert_eq!(lines.len(), 4);
    for (i, l) in lines.iter().enumerate() {
        let f: Vec<&str> = l.split(' ').collect();
        assert_eq!(f.len(), 3, "{l}");
        assert_eq!(f[0], format!("{i:04}"));
        assert_eq!(f[1], format!("{}.000", 1_794_772_920 + i as i64));
        assert_eq!(f[2].len(), 64);
        assert!(std::path::Path::new(&o1.join(format!("frame-{i:04}.ppm"))).exists());
    }
    // The hash is of the pixels the file holds.
    let ppm = std::fs::read(o1.join("frame-0000.ppm")).unwrap();
    assert!(ppm.starts_with(b"P6\n320 240\n255\n"));
    let header = b"P6\n320 240\n255\n".len();
    let mut xrgb = Vec::new();
    for px in ppm[header..].chunks(3) {
        xrgb.extend_from_slice(&[px[2], px[1], px[0], 0]);
    }
    assert_eq!(
        to_hex(&oa_sha256::sha256(&xrgb)),
        lines[0].split(' ').nth(2).unwrap()
    );
    // Same inputs, same hashes; and without the images, the same hashes again.
    cli::run(&cli_args(&snap, &oaf, &o2, &[]), &mut Vec::new()).unwrap();
    assert_eq!(std::fs::read_to_string(o2.join("hashes.txt")).unwrap(), h1);
    cli::run(
        &cli_args(&snap, &oaf, &o3, &["--hashes-only"]),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(o3.join("hashes.txt")).unwrap(), h1);
    assert!(!o3.join("frame-0000.ppm").exists());
    // The aircraft move: consecutive frames differ. A different step is a different run.
    let hs: Vec<&str> = lines.iter().map(|l| l.split(' ').nth(2).unwrap()).collect();
    assert_ne!(hs[0], hs[1]);
    // The traffic is really on the picture: with no targets allowed the frame differs.
    let o4 = dir.join("d");
    cli::run(
        &cli_args(&snap, &oaf, &o4, &["--max-targets", "0", "--allow-loss"]),
        &mut Vec::new(),
    )
    .unwrap();
    assert_ne!(std::fs::read_to_string(o4.join("hashes.txt")).unwrap(), h1);
}

// REQ: OA-DSP-044, OA-DSP-107
#[test]
fn the_vector_leader_and_diagnostics_flags_reach_the_frames() {
    let dir = tmp("replay-cli-style");
    let (snap, oaf) = write_inputs(&dir);
    let hashes = |name: &str, extra: &[&str]| {
        let out = dir.join(name);
        let _ = std::fs::remove_dir_all(&out);
        cli::run(&cli_args(&snap, &oaf, &out, extra), &mut Vec::new()).unwrap();
        std::fs::read_to_string(out.join("hashes.txt")).unwrap()
    };
    let base = hashes("base", &["--hashes-only"]);
    assert_eq!(
        hashes("base2", &["--hashes-only"]),
        base,
        "the same run twice"
    );
    // Each control changes the picture: the vector (off by default), the fixed leader, the
    // readouts of the legend, the key narrowed to what the frame shows.
    for flags in [
        &["--vector-min", "2"][..],
        &["--leader-dir", "NW", "--hashes-only"][..],
        &["--leader-len", "3", "--leader-dir", "E", "--hashes-only"][..],
        &["--diagnostics", "--hashes-only"][..],
        &["--key-present-only", "--hashes-only"][..],
    ] {
        let mut flags = flags.to_vec();
        flags.push("--hashes-only");
        assert_ne!(hashes("flagged", &flags), base, "{flags:?}");
    }
    // Naming the direction fixes it: the run is the same every time.
    let named = ["--leader-dir", "E", "--hashes-only"];
    assert_eq!(hashes("named", &named), hashes("named2", &named));
    // The three aircraft of the clip are a mile apart: their east blocks cover each other, so the
    // declutter moves some, and the default run is not the run with every block fixed east.
    assert_ne!(hashes("named", &named), base);
}

// REQ: OA-DSP-044
#[test]
fn bad_arguments_are_usage_errors_and_a_window_without_reports_fails_plainly() {
    let dir = tmp("replay-cli-bad");
    let (snap, oaf) = write_inputs(&dir);
    let out = dir.join("o");
    let ok = cli_args(&snap, &oaf, &out, &[]);
    let with = |flag: &str, value: &str| {
        let mut v = ok.clone();
        let i = v.iter().position(|a| a == flag).unwrap();
        v[i + 1] = value.to_string();
        v
    };
    for (flag, value) in [
        ("--start", "tomorrow"),
        ("--start", "2026-13-01T00:00:00Z"),
        ("--start", "nan"),
        ("--duration-s", "-1"),
        ("--duration-s", "0"),
        ("--step-s", "0.01"),
        ("--step-s", "inf"),
        ("--duration-s", "86401"),
        ("--range-nm", "0"),
        ("--size", "10x10"),
        ("--centre", "91,0"),
    ] {
        let e = cli::run(&with(flag, value), &mut Vec::new()).unwrap_err();
        assert!(matches!(e, cli::CliError::Usage(_)), "{flag} {value}: {e}");
    }
    let mut extra = ok.clone();
    extra.extend(args(&["--trail-n", "17"]));
    assert!(matches!(
        cli::run(&extra, &mut Vec::new()),
        Err(cli::CliError::Usage(_))
    ));
    let mut extra = ok.clone();
    extra.extend(args(&["--vector-min", "31"]));
    assert!(matches!(
        cli::run(&extra, &mut Vec::new()),
        Err(cli::CliError::Usage(_))
    ));
    // The velocity vector is its own control: off by default, then 1, 2, 4 or 8 minutes.
    let parsed = cli::parse_args(&ok).unwrap();
    assert_eq!(parsed.style.vector_min, 0.0);
    assert!(
        parsed.declutter,
        "the leader direction is chosen unless it is given"
    );
    for (minutes, good) in [
        ("0", true),
        ("1", true),
        ("2", true),
        ("4", true),
        ("8", true),
        ("3", false),
        ("16", false),
        ("-1", false),
    ] {
        let mut extra = ok.clone();
        extra.extend(args(&["--vector-min", minutes]));
        assert_eq!(
            cli::parse_args(&extra).is_ok(),
            good,
            "--vector-min {minutes}"
        );
    }
    let mut extra = ok.clone();
    extra.extend(args(&["--leader-dir", "NW", "--leader-len", "2"]));
    let parsed = cli::parse_args(&extra).unwrap();
    assert_eq!(
        (
            parsed.style.leader_dir,
            parsed.style.leader_len,
            parsed.declutter
        ),
        (oa_display::traffic::LeaderDir::NW, 2, false),
        "a given direction fixes it and turns the declutter off"
    );
    for bad in [
        ["--leader-dir", "UP"],
        ["--leader-len", "4"],
        ["--leader-len", "x"],
    ] {
        let mut extra = ok.clone();
        extra.extend(args(&bad));
        assert!(
            matches!(cli::parse_args(&extra), Err(cli::CliError::Usage(_))),
            "{bad:?}"
        );
    }
    assert!(!cli::parse_args(&ok).unwrap().diagnostics);
    let mut extra = ok.clone();
    extra.extend(args(&["--diagnostics"]));
    assert!(cli::parse_args(&extra).unwrap().diagnostics);
    // The raw witness binds the pixels; the readouts change them.
    extra.extend(args(&[
        "--raw-only",
        "--raw-receipt",
        "recorded",
        "--raw-witness-out",
        "w.oarw",
    ]));
    assert!(matches!(
        cli::parse_args(&extra),
        Err(cli::CliError::Usage(_))
    ));
    let mut extra = ok.clone();
    extra.extend(args(&["--raw-only"]));
    assert!(matches!(
        cli::parse_args(&extra),
        Err(cli::CliError::Usage(_))
    ));
    let mut extra = ok.clone();
    extra.extend(args(&["--raw-receipt", "recorded"]));
    assert!(matches!(
        cli::parse_args(&extra),
        Err(cli::CliError::Usage(_))
    ));
    let mut twice = ok.clone();
    twice.extend(args(&["--step-s", "1"]));
    assert!(matches!(
        cli::run(&twice, &mut Vec::new()),
        Err(cli::CliError::Usage(_))
    ));
    assert!(matches!(
        cli::run(&args(&["--snapshot", "x"]), &mut Vec::new()),
        Err(cli::CliError::Usage(_))
    ));
    // A start long after the clip: no reports, a plain failure, no images.
    let e = cli::run(&with("--start", "1894772920"), &mut Vec::new()).unwrap_err();
    assert!(matches!(e, cli::CliError::Failed(_)), "{e}");
    assert!(e.to_string().contains("no reports"), "{e}");
}

// REQ: OA-DSP-044
#[test]
fn times_parse_as_unix_seconds_or_utc_and_print_back() {
    assert_eq!(cli::parse_time("1794772800").unwrap(), T0);
    assert_eq!(cli::parse_time("2026-11-15T20:00:00Z").unwrap(), T0);
    assert_eq!(
        cli::parse_time("2026-11-15T20:00:01.5Z").unwrap(),
        T0 + 1_500_000_000
    );
    assert_eq!(cli::parse_time("1970-01-01T00:00:00Z").unwrap(), 0);
    assert_eq!(
        cli::parse_time("2000-03-01T00:00:00Z").unwrap(),
        951_868_800 * S
    );
    assert!(cli::parse_time("2026-11-15 20:00:00").is_err());
    assert!(cli::parse_time("2026-11-15T20:00:60Z").is_err());
    assert!(cli::parse_time("2026-11-15T24:00:00Z").is_err());
    assert_eq!(cli::stamp_of(T0), "2026-11-15T20:00:00Z");
    assert_eq!(
        cli::stamp_of(T0 + 1_500_000_000),
        "2026-11-15T20:00:01.500Z"
    );
    assert_eq!(cli::unix_text(T0 + 1_500_000_000), "1794772801.500");
}

/// Owned columns for `store_add`: every row at `T0` for address 1 at Chicago, standing still.
struct Cols {
    t: Vec<i64>,
    addr: Vec<u32>,
    ident: Vec<u16>,
    ident_ns: Vec<i64>,
    ident_conflict: Vec<u8>,
    lat: Vec<i32>,
    lon: Vec<i32>,
    v: Vec<f32>,
    r95: Vec<f64>,
    alt: Vec<f32>,
    vrate: Vec<i16>,
    flags: Vec<u16>,
}

fn cols(n: usize) -> Cols {
    Cols {
        t: vec![T0; n],
        addr: vec![1; n],
        ident: vec![u16::MAX; n],
        ident_ns: vec![i64::MIN; n],
        ident_conflict: vec![0; n],
        lat: vec![ORD.0; n],
        lon: vec![ORD.1; n],
        v: vec![0.0; n],
        r95: vec![oa_track::r95_m_of(&COV); n],
        alt: vec![0.0; n],
        vrate: vec![NO_VRATE; n],
        flags: vec![0; n],
    }
}

fn view(c: &Cols) -> RowColumns<'_> {
    RowColumns {
        t_ns: &c.t,
        addr: &c.addr,
        ident: &c.ident,
        ident_ns: &c.ident_ns,
        ident_conflict: &c.ident_conflict,
        lat_e7: &c.lat,
        lon_e7: &c.lon,
        vel_east_mps: &c.v,
        vel_north_mps: &c.v,
        r95_m: &c.r95,
        alt_ft: &c.alt,
        vrate_fpm: &c.vrate,
        flags: &c.flags,
        // Fresh: the measurement is the row's own time. OA-DSP-099 tests set their own.
        meas_ns: Some(&c.t),
    }
}

// REQ: OA-DSP-047
#[test]
fn columns_of_different_lengths_are_an_error_before_any_row_is_read() {
    let mut s = RowStore::default();
    let mut c = cols(2);
    c.lat.pop();
    let e = store_add(&mut s, &view(&c), i64::MIN).unwrap_err();
    assert_eq!(
        e,
        RowsError::ColumnLength {
            column: "lat_e7",
            got: 1,
            want: 2
        }
    );
    assert_eq!(store_rows(&s), 0, "nothing was stored");
    assert!(e.to_string().contains("lat_e7"));
}

#[test]
fn invalid_mode_a_binding_is_counted_and_never_becomes_a_target() {
    let mut columns = cols(1);
    columns.ident[0] = 0o1234;
    // A numeric code without a source-observation time is not usable identity.
    let mut store = RowStore::default();
    let stats = store_add(&mut store, &view(&columns), i64::MIN).unwrap();
    assert_eq!(
        (stats.kept, stats.invalid_identity, store_loss(&stats)),
        (0, 1, 1)
    );
    assert_eq!(store_rows(&store), 0);
}

// REQ: OA-DSP-047
#[test]
fn every_row_is_counted_by_reason_and_rows_before_the_window_are_not_a_loss() {
    let mut s = RowStore::default();
    let mut c = cols(3);
    c.t = vec![T0 - 10 * S, T0, T0 + S];
    c.addr = vec![1, 1, 2];
    let st = store_add(&mut s, &view(&c), T0).unwrap();
    assert_eq!((st.rows_in, st.before_window, st.kept), (3, 1, 2));
    assert_eq!(store_loss(&st), 0);
    assert_eq!((store_rows(&s), store_addresses(&s)), (2, 2));
}

// REQ: OA-DSP-047
#[test]
fn a_value_that_does_not_fit_is_clamped_or_unknown_and_counted_never_the_absent_value() {
    let mut s = RowStore::default();
    let mut c = cols(5);
    c.t = (0..5).map(|k| T0 + k * S).collect();
    c.alt = vec![3.0e38, -3.0e9, f32::NAN, 35_000.0, 100.0];
    c.flags = vec![RF_HAS_ALT, RF_HAS_ALT, RF_HAS_ALT, 0, RF_HAS_ALT];
    c.r95[4] = f64::NAN;
    let st = store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!((st.alt_clamped, st.alt_not_finite, st.r95_bad), (2, 1, 1));
    let mut set = targets_new(2).unwrap();
    let alts: Vec<i32> =
        c.t.iter()
            .map(|&t| {
                targets_clear(&mut set);
                targets_at(
                    &s,
                    &Callsigns::default(),
                    t,
                    &DEFAULT_CONVERT,
                    &proj(),
                    &mut set,
                );
                targets_columns(&set).alt_ft[0]
            })
            .collect();
    assert_eq!(alts[0], i32::MAX);
    assert_eq!(
        alts[1],
        NO_ALT + 1,
        "clamped to one above the sentinel, not the sentinel"
    );
    assert_eq!(
        alts[2], NO_ALT,
        "a flagged altitude that is not a number is counted and absent"
    );
    assert_eq!(alts[3], NO_ALT, "no altitude flag, no altitude");
    assert_eq!(alts[4], 100);
    // The unknown 95% radius is NaN on the target, which the display marks.
    assert!(targets_columns(&set).r95_m[0].is_nan());
    // A speed beyond the field is the largest the field holds, never the absent value.
    let mut fast = cols(1);
    fast.addr = vec![2];
    fast.v = vec![1e9];
    let st = store_add(&mut s, &view(&fast), i64::MIN).unwrap();
    assert_eq!(st.speed_clamped, 1);
    targets_clear(&mut set);
    targets_at(
        &s,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert!(targets_columns(&set).gs_dkt.contains(&(NO_U16 - 1)));
}

// REQ: OA-DSP-047
#[test]
fn extreme_times_neither_panic_nor_show_a_row_as_current() {
    let mut s = RowStore::default();
    let mut old = cols(1);
    old.t = vec![i64::MIN + 5];
    old.flags = vec![RF_REACQUIRED];
    store_add(&mut s, &view(&old), i64::MIN).unwrap();
    let mut set = targets_new(2).unwrap();
    let st = targets_at(
        &s,
        &Callsigns::default(),
        i64::MAX,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!(
        (st.ended, st.added),
        (1, 0),
        "a difference beyond i64 is an ended track"
    );
    // A trail step that overflows the arithmetic is counted, not wrapped.
    let mut now = cols(1);
    now.addr = vec![2];
    store_add(&mut s, &view(&now), i64::MIN).unwrap();
    let cfg = ConvertConfig {
        trail_step_ns: i64::MAX,
        ..DEFAULT_CONVERT
    };
    let st = targets_at(&s, &Callsigns::default(), T0, &cfg, &proj(), &mut set);
    assert_eq!((st.added, st.time_overflow), (1, 1));
}

// REQ: OA-DSP-047
#[test]
fn a_reacquired_window_that_could_reach_the_absent_age_is_refused() {
    let cfg = ConvertConfig {
        reacq_window_s: u16::MAX,
        ..DEFAULT_CONVERT
    };
    assert!(convert_check(&cfg).is_err());
    let c = ReplayConfig {
        convert: cfg,
        ..frame_cfg()
    };
    assert!(matches!(
        replay_new(model(), &c),
        Err(oa_scope_replay::frame::ReplayError::Config(_))
    ));
    assert!(convert_check(&ConvertConfig {
        reacq_window_s: 65_534,
        ..DEFAULT_CONVERT
    })
    .is_ok());
}

// REQ: OA-DSP-047
#[test]
fn the_store_refuses_at_its_named_capacities_and_counts_each_refusal() {
    // One row past the rows-per-address capacity.
    let mut s = RowStore::default();
    let mut c = cols(MAX_ROWS_PER_ADDRESS + 1);
    c.t = (0..c.t.len() as i64).map(|k| T0 + k).collect();
    let st = store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!(
        (st.kept, st.address_rows_full),
        (MAX_ROWS_PER_ADDRESS as u64, 1)
    );
    assert_eq!(store_loss(&st), 1);
    // One address past the address table.
    let mut s = RowStore::default();
    let mut c = cols(MAX_STORE_ADDRESSES + 1);
    c.addr = (0..c.addr.len() as u32).collect();
    let st = store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!(
        (st.kept, st.address_table_full),
        (MAX_STORE_ADDRESSES as u64, 1)
    );
    assert_eq!(store_addresses(&s), MAX_STORE_ADDRESSES);
}

fn call_row(t: i64, addr: u32, cs: &str) -> (i64, u32, [u8; 8]) {
    (T0 + t * S, addr, calls(cs))
}

fn build_calls(rows: &[(i64, u32, [u8; 8])]) -> (Callsigns, CallsignStats) {
    let t: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let a: Vec<u32> = rows.iter().map(|r| r.1).collect();
    let c: Vec<[u8; 8]> = rows.iter().map(|r| r.2).collect();
    callsigns_build(&t, &a, &c).unwrap()
}

// REQ: OA-DSP-048
#[test]
fn two_callsigns_for_one_address_at_one_instant_are_a_conflict_whatever_the_order() {
    let rows = [
        call_row(5, 1, "AAL1"),
        call_row(9, 1, "UAL7"),
        call_row(9, 1, "DAL3"),
        call_row(12, 1, "AAL1"),
    ];
    let mut rev = rows;
    rev.reverse();
    let (a, sa) = build_calls(&rows);
    let (b, sb) = build_calls(&rev);
    assert_eq!(a, b, "the result does not depend on the order of the input");
    assert_eq!((sa.conflicts, sb.conflicts), (1, 1));
    let at = |t: i64| callsign_at(&a, 1, T0 + t * S);
    assert_eq!((at(6).callsign, at(6).conflict), (calls("AAL1"), false));
    assert_eq!((at(9).callsign, at(9).conflict), ([0; 8], true));
    assert!(
        at(11).conflict,
        "a conflict stands until the next report with a callsign"
    );
    assert_eq!((at(12).callsign, at(12).conflict), (calls("AAL1"), false));
    // The same callsign twice at one instant is no conflict.
    let (c, sc) = build_calls(&[call_row(1, 2, "N1"), call_row(1, 2, "N1")]);
    assert_eq!(sc.conflicts, 0);
    assert!(!callsign_at(&c, 2, T0 + S).conflict);
    // Mismatched columns are an error.
    assert!(callsigns_build(&[1, 2], &[1], &[[0; 8]]).is_err());
}

// REQ: OA-DSP-048
#[test]
fn a_conflicting_target_carries_the_conflict_flag_and_no_callsign() {
    let mut o = output_new(4);
    push(&mut o, T0 + 9 * S, 1, ORD, (0.0, 0.0), 0.0, COV, 0);
    let (c, _) = build_calls(&[call_row(9, 1, "UAL7"), call_row(9, 1, "DAL3")]);
    let mut set = targets_new(2).unwrap();
    targets_at(
        &store_of(&o),
        &c,
        T0 + 9 * S,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    let cols = targets_columns(&set);
    assert_eq!(cols.flags[0] & T_CS_CONFLICT, T_CS_CONFLICT);
    assert_eq!(cols.callsign[0], [0; 8]);
}

// REQ: OA-DSP-049
#[test]
fn start_times_are_integer_exact_calendar_checked_and_bounded() {
    // Nanoseconds survive: an f64 could not hold 1.79e18 to the nanosecond.
    assert_eq!(
        cli::parse_time("2026-11-15T20:00:00.123456789Z").unwrap(),
        T0 + 123_456_789
    );
    assert_eq!(
        cli::parse_time("1794772800.123456789").unwrap(),
        T0 + 123_456_789
    );
    assert_eq!(cli::parse_time("1794772800.5").unwrap(), T0 + S / 2);
    // Leap years and the days of each month.
    for (ok, text) in [
        (true, "2024-02-29T00:00:00Z"),
        (true, "2000-02-29T00:00:00Z"),
        (false, "2025-02-29T00:00:00Z"),
        (false, "2100-02-29T00:00:00Z"),
        (false, "2026-02-30T00:00:00Z"),
        (false, "2026-04-31T00:00:00Z"),
        (true, "2026-04-30T23:59:59Z"),
        (false, "2026-00-10T00:00:00Z"),
        (false, "2026-11-00T00:00:00Z"),
    ] {
        assert_eq!(cli::parse_time(text).is_ok(), ok, "{text}");
    }
    // The last whole year an i64 of ns holds is 2261; 2262 and 1969 are refused, not saturated.
    assert!(cli::parse_time("2261-12-31T23:59:59.999999999Z").is_ok());
    assert!(cli::parse_time("2262-01-01T00:00:00Z").is_err());
    assert!(cli::parse_time("1969-12-31T23:59:59Z").is_err());
    assert_eq!(cli::parse_time("9223372036.854775807").unwrap(), i64::MAX);
    assert!(cli::parse_time("9223372036.854775808").is_err());
    assert!(
        cli::parse_time("253402300799").is_err(),
        "year 9999 does not fit ns"
    );
    // Not integer-exact forms.
    for text in [
        "1e9",
        "inf",
        "-5",
        "+5",
        "1794772800.",
        ".5",
        "1794772800.1234567891",
        "2026-11-15T20:00:00.Z",
        "2026-11-15T20:00:00.1234567891Z",
        "2026-1-5T20:00:00Z",
        "2026-11-15T20:00Z",
    ] {
        assert!(cli::parse_time(text).is_err(), "{text}");
    }
}

// REQ: OA-DSP-050
#[test]
fn a_non_empty_out_dir_is_refused_unless_overwrite_and_overwrite_deletes_only_our_files() {
    let dir = tmp("replay-cli-outdir");
    let (snap, oaf) = write_inputs(&dir);
    let out = dir.join("o");
    cli::run(&cli_args(&snap, &oaf, &out, &[]), &mut Vec::new()).unwrap();
    // An earlier, longer run left a frame that this run would not overwrite.
    std::fs::write(out.join("frame-0007.ppm"), b"old").unwrap();
    std::fs::write(out.join("notes.txt"), b"keep").unwrap();
    std::fs::write(out.join("frame-x.ppm"), b"keep").unwrap();
    let e = cli::run(&cli_args(&snap, &oaf, &out, &[]), &mut Vec::new()).unwrap_err();
    assert!(matches!(e, cli::CliError::Failed(_)), "{e}");
    assert!(e.to_string().contains("--overwrite"), "{e}");
    assert!(
        out.join("frame-0007.ppm").exists(),
        "a refused run deletes nothing"
    );
    cli::run(
        &cli_args(&snap, &oaf, &out, &["--overwrite"]),
        &mut Vec::new(),
    )
    .unwrap();
    assert!(
        !out.join("frame-0007.ppm").exists(),
        "the stray frame of the earlier run is gone"
    );
    assert!(out.join("notes.txt").exists() && out.join("frame-x.ppm").exists());
    assert!(out.join("frame-0003.ppm").exists() && out.join("hashes.txt").exists());
    // A directory that does not exist, and an empty one, are fine.
    cli::run(
        &cli_args(&snap, &oaf, &dir.join("new"), &[]),
        &mut Vec::new(),
    )
    .unwrap();
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    cli::run(&cli_args(&snap, &oaf, &empty, &[]), &mut Vec::new()).unwrap();
}

// REQ: OA-DSP-051
#[test]
fn a_run_that_loses_work_writes_everything_says_so_and_fails_unless_allowed() {
    let dir = tmp("replay-cli-loss");
    let (snap, oaf) = write_inputs(&dir);
    // Room for one target of three: the display refuses the others, in every frame.
    let (o1, o2) = (dir.join("a"), dir.join("b"));
    let mut said = Vec::new();
    let e = cli::run(
        &cli_args(&snap, &oaf, &o1, &["--max-targets", "1"]),
        &mut said,
    )
    .unwrap_err();
    let said = String::from_utf8(said).unwrap();
    assert!(matches!(e, cli::CliError::Loss(_)), "{e}");
    assert!(
        said.contains("loss     targets refused, display full (target-frames): 8"),
        "{said}"
    );
    assert!(
        o1.join("hashes.txt").exists(),
        "the output is written before the verdict"
    );
    // With --allow-loss the same run succeeds, and the report still says what was lost.
    let mut said2 = Vec::new();
    cli::run(
        &cli_args(&snap, &oaf, &o2, &["--max-targets", "1", "--allow-loss"]),
        &mut said2,
    )
    .unwrap();
    let said2 = String::from_utf8(said2).unwrap();
    assert!(said2.contains("allowed by --allow-loss"), "{said2}");
    assert_eq!(
        std::fs::read_to_string(o1.join("hashes.txt")).unwrap(),
        std::fs::read_to_string(o2.join("hashes.txt")).unwrap()
    );
}

/// A clip like `write_inputs`, but of two aircraft, each report built by `make(aircraft, row)`.
/// One report a second for 150 s at 250 knots east, in one frame a second.
fn write_two_aircraft_clip(
    dir: &std::path::Path,
    make: impl Fn(usize, i64, &mut Row),
) -> (std::path::PathBuf, std::path::PathBuf) {
    let snap = dir.join("m.snap");
    std::fs::write(&snap, oa_airspace::snapshot::encode(&model()).unwrap()).unwrap();
    let oaf = dir.join("clip.oaf");
    let mut file = Vec::new();
    for sec in 0..150i64 {
        let mut r = Reports::default();
        for (k, addr) in [0xA00011u32, 0xA00012].into_iter().enumerate() {
            let mut row: Row = ROW_EMPTY;
            row.time_ns = T0 + sec * S;
            row.icao = addr;
            row.lat_e7 = ORD.0 + 200_000 * k as i32;
            row.lon_e7 = ORD.1 - 1_000_000 + (sec as i32) * 15_700;
            row.baro_alt_ft = 10_000 + 1_000 * k as i32;
            row.gs_dkt = 2_500;
            row.track_ddeg = 900;
            make(k, sec, &mut row);
            reports_push(&mut r, &row);
        }
        let mut payload = Vec::new();
        encode_payload(&mut payload, &r, 0, 2).unwrap();
        let mut buf = vec![0u8; payload.len() + 256];
        let n =
            oa_feed::encode_frame(&mut buf, 1, 0, sec as u64, T0 + sec * S, 0, &payload).unwrap();
        file.extend_from_slice(&buf[..n]);
    }
    std::fs::write(&oaf, file).unwrap();
    (snap, oaf)
}

// REQ: OA-DSP-051
#[test]
fn tracked_mode_draws_below_bar_and_unknown_quality_aircraft_and_reports_them_as_such() {
    let dir = tmp("replay-cli-live-quality");
    // Aircraft 0 reports NACp 7 (below the 91.227 bar of 8) with every other field at the bar;
    // aircraft 1 reports no quality field at all.
    let (snap, oaf) = write_two_aircraft_clip(&dir, |k, _, row| {
        if k == 0 {
            row.nic = 8;
            row.nac_p = 7;
            row.nac_v = 2;
            row.sil = 3;
            row.version = 2;
        }
    });
    let mut said = Vec::new();
    cli::run(&cli_args(&snap, &oaf, &dir.join("out"), &[]), &mut said).unwrap();
    let said = String::from_utf8(said).unwrap();
    // Clip frames are read from the warm-up start (T0 + 20 s) less the 2 s read margin up to the
    // end of the last frame (T0 + 124 s) plus the margin: seconds 18..=126, that is 109 reports
    // per aircraft, 218 in all. Live mode admits every one, and removes none as invalid.
    assert!(
        said.contains("adsb     of 218 reports, 218 admitted, 0 removed as invalid"),
        "{said}"
    );
    assert!(!said.contains("passed the quality gates"), "{said}");
    // Both are below the bar (NACp 7; no quality at all): 218 low quality. Only aircraft 1 has
    // no accuracy to read: its 109 reports have unknown position accuracy.
    assert!(
        said.contains("218 low quality (below the 14 CFR 91.227 bar, tracked and marked) and 109 with unknown position accuracy"),
        "{said}"
    );
    assert!(
        said.contains("targets  at most 2 drawn in a frame"),
        "{said}"
    );
    assert!(said.contains("loss     none"), "{said}");
}

// REQ: OA-DSP-051
#[test]
fn tracked_mode_report_counts_an_invalid_position_under_the_invalid_removal() {
    // The clip decoder already drops a record whose position is off the globe (counted on the clip
    // line), so an invalid report reaches the admission only from a caller that builds reports
    // itself. Five reports: four valid ones and one with latitude 90 degrees plus one unit.
    let mut reports = Reports::default();
    for k in 0..5i64 {
        let mut row: Row = ROW_EMPTY;
        row.time_ns = T0 + k * S;
        row.icao = 0xA00021;
        row.lat_e7 = if k == 2 { 900_000_001 } else { ORD.0 };
        row.lon_e7 = ORD.1 + 15_700 * k as i32;
        row.nic = 8;
        row.nac_p = 10;
        row.nac_v = 2;
        row.sil = 3;
        row.version = 2;
        reports_push(&mut reports, &row);
    }
    let (_, stats) = oa_track::adsb::adsb_measurements(&reports, &oa_track::adsb::LIVE_ADSB_CONFIG);
    // 5 reports in; the invalid one is removed, the 4 others admitted, all at the bar (NACp 10,
    // NIC 8, SIL 3, version 2) so none low quality, and with accuracy so none unknown.
    assert_eq!(
        cli::adsb_line(&stats),
        "adsb     of 5 reports, 4 admitted, 1 removed as invalid (position off the globe); of the admitted, 0 low quality (below the 14 CFR 91.227 bar, tracked and marked) and 0 with unknown position accuracy; 0 with an invalid squawk (tracked without a code)"
    );
}

// REQ: OA-ADSB-176
#[test]
fn the_adsb_line_reports_the_invalid_squawk_count() {
    // Derivation: a stats record with 3 invalid squawks ends the line with exactly that count.
    let stats = oa_track::adsb::AdsbStats {
        squawk_invalid: 3,
        ..oa_track::adsb::AdsbStats::default()
    };
    assert!(cli::adsb_line(&stats).ends_with("; 3 with an invalid squawk (tracked without a code)"));
}

// REQ: OA-DSP-051
#[test]
fn removal_names_match_oa_truth() {
    assert_eq!(cli::REMOVE_NAMES, oa_truth::REMOVE_NAMES);
}

// REQ: OA-DSP-046
#[test]
fn a_position_off_the_globe_is_a_loss_not_the_edge_of_the_scope() {
    let mut s = RowStore::default();
    let mut bad = cols(2);
    bad.addr = vec![1, 2];
    bad.lat = vec![ORD.0, 900_000_001];
    store_add(&mut s, &view(&bad), i64::MIN).unwrap();
    let mut set = targets_new(4).unwrap();
    let st = targets_at(
        &s,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!((st.added, st.off_map, st.invalid_position), (1, 0, 1));
}

// REQ: OA-DSP-049
#[test]
fn a_duration_that_is_not_a_whole_number_of_steps_is_a_usage_error() {
    let dir = tmp("replay-cli-multiple");
    let (snap, oaf) = write_inputs(&dir);
    let mut a = cli_args(&snap, &oaf, &dir.join("o"), &[]);
    let i = a.iter().position(|x| x == "--duration-s").unwrap();
    a[i + 1] = "4.5".into();
    assert!(matches!(
        cli::run(&a, &mut Vec::new()),
        Err(cli::CliError::Usage(_))
    ));
}

// REQ: OA-DSP-047
#[test]
fn the_capacities_are_a_parameter_and_each_refuses_with_a_named_error_or_count() {
    // Total rows: checked from the declared sizes before any row is stored.
    let caps = StoreCaps {
        addresses: 2,
        rows_per_address: 2,
        rows: 3,
    };
    let mut s = RowStore::default();
    let e = store_add_with(&mut s, &view(&cols(4)), i64::MIN, &caps).unwrap_err();
    assert_eq!(
        e,
        RowsError::TooMany {
            what: "stored tracker rows",
            wanted: 4,
            max: 3
        }
    );
    assert_eq!(store_rows(&s), 0, "nothing was stored");
    // Rows before the window do not count against the cap.
    let mut c = cols(4);
    c.t = vec![T0 - S, T0 - S, T0, T0];
    let st = store_add_with(&mut s, &view(&c), T0, &caps).unwrap();
    assert_eq!((st.kept, st.before_window), (2, 2));
    // Rows per address and addresses, with the small caps.
    let mut s = RowStore::default();
    let mut c = cols(3);
    c.addr = vec![1, 1, 1];
    let st = store_add_with(&mut s, &view(&c), i64::MIN, &caps).unwrap();
    assert_eq!((st.kept, st.address_rows_full), (2, 1));
    let mut c = cols(3);
    c.addr = vec![1, 2, 3];
    let st = store_add_with(&mut RowStore::default(), &view(&c), i64::MIN, &caps).unwrap();
    assert_eq!((st.kept, st.address_table_full), (2, 1));
    // The production caps are the constants.
    assert_eq!(STORE_CAPS.rows, MAX_STORE_ROWS);
    // The callsign reports.
    let e = callsigns_build_with(&[1, 2, 3], &[1, 1, 1], &[[0; 8]; 3], 2).unwrap_err();
    assert_eq!(
        e,
        RowsError::TooMany {
            what: "reports for callsigns",
            wanted: 3,
            max: 2
        }
    );
    assert!(e.to_string().contains("over the limit of 2"));
    assert!(callsigns_build_with(&[1, 2], &[1, 1], &[[0; 8]; 2], 2).is_ok());
}

// REQ: OA-DSP-047
#[test]
fn a_velocity_that_is_not_a_number_is_counted_and_shown_as_unknown() {
    let mut s = RowStore::default();
    let mut c = cols(3);
    c.addr = vec![1, 2, 3];
    c.v = vec![f32::NAN, 0.0, f32::INFINITY];
    let st = store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!((st.kept, st.velocity_not_finite), (3, 2));
    assert_eq!(store_loss(&st), 0, "shown as unknown, not a loss");
    let mut total = StoreStats::default();
    store_stats_add(&mut total, &st);
    store_stats_add(&mut total, &st);
    assert_eq!(total.velocity_not_finite, 4);
}

// REQ: OA-DSP-046
#[test]
fn a_bad_history_position_drops_that_dot_only_and_the_target_stays() {
    let mut s = RowStore::default();
    let mut c = cols(3);
    c.t = vec![T0 - 10 * S, T0 - 5 * S, T0];
    c.lat = vec![ORD.0, 900_000_001, ORD.0];
    store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!(store_finish(&mut s), 0);
    let mut set = targets_new(4).unwrap();
    let cfg = ConvertConfig {
        trail_n: 2,
        trail_step_ns: 5 * S,
        stale_ns: 3 * S,
        reacq_window_s: 10,
        meas_old_ns: DEFAULT_CONVERT.meas_old_ns,
    };
    let st = targets_at(&s, &Callsigns::default(), T0, &cfg, &proj(), &mut set);
    assert_eq!((st.added, st.trail_dropped), (1, 1));
    assert_eq!(oa_display::traffic::targets_malformed(&set), 0);
    assert_eq!(
        targets_columns(&set).trail_len,
        vec![1],
        "the good dot stays"
    );
}

// REQ: OA-DSP-047
#[test]
fn the_reacquired_age_is_found_by_search_and_only_inside_the_window() {
    let mut s = RowStore::default();
    let mut c = cols(4);
    c.t = vec![T0 - 30 * S, T0 - 6 * S, T0 - 2 * S, T0];
    c.flags = vec![RF_REACQUIRED, RF_REACQUIRED, 0, 0];
    store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!(store_finish(&mut s), 0);
    let ages = |win: u16, at: i64| {
        let mut set = targets_new(2).unwrap();
        let cfg = ConvertConfig {
            reacq_window_s: win,
            ..DEFAULT_CONVERT
        };
        targets_at(&s, &Callsigns::default(), at, &cfg, &proj(), &mut set);
        targets_columns(&set).reacq_age_s.first().copied()
    };
    assert_eq!(ages(10, T0), Some(6), "the newest reacquired row, 6 s ago");
    assert_eq!(ages(5, T0), Some(NO_REACQ), "outside a 5 s window");
    assert_eq!(
        ages(60, T0 - 2 * S),
        Some(4),
        "never a row later than the time asked"
    );
}

// REQ: OA-DSP-048
#[test]
fn space_padding_and_nul_padding_are_the_same_callsign() {
    let (c, st) = build_calls(&[
        (T0, 1, *b"UAL1    "),
        (T0, 1, *b"UAL1\0\0\0\0"),
        (T0 + S, 2, *b"        "),
    ]);
    assert_eq!(st.conflicts, 0, "no conflict between two spellings");
    assert_eq!(st.empty, 1, "spaces only is no callsign");
    assert_eq!(callsign_at(&c, 1, T0).callsign, calls("UAL1"));
}

// REQ: OA-DSP-044
#[test]
fn replay_new_refuses_two_trail_lengths() {
    let cfg = ReplayConfig {
        centre_lat_e7: ORD.0,
        centre_lon_e7: ORD.1,
        range_nm: 30.0,
        width: 320,
        height: 240,
        max_targets: 4,
        style: oa_display::traffic::TrafficStyle {
            trail_n: 3,
            ..oa_display::traffic::DEFAULT_STYLE
        },
        convert: DEFAULT_CONVERT,
    };
    assert!(matches!(
        replay_new(model(), &cfg),
        Err(oa_scope_replay::frame::ReplayError::Config(_))
    ));
}

/// The clip of `write_inputs` with `extra` bytes appended.
fn clip_with(dir: &std::path::Path, extra: &[u8]) -> std::path::PathBuf {
    let (_, oaf) = write_inputs(dir);
    let mut bytes = std::fs::read(&oaf).unwrap();
    bytes.extend_from_slice(extra);
    let out = dir.join("clip2.oaf");
    std::fs::write(&out, bytes).unwrap();
    out
}

fn frame_bytes(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; payload.len() + 256];
    let n = oa_feed::encode_frame(&mut buf, kind, 0, 9_999, T0 + 120 * S, 0, payload).unwrap();
    buf.truncate(n);
    buf
}

fn raw_message(frame_time_ns: i64, row_time_ns: i64, addr: u32, lon_e7: i32) -> Vec<u8> {
    raw_message_rows(frame_time_ns, &[(row_time_ns, addr, lon_e7)])
}

fn raw_message_rows(frame_time_ns: i64, rows: &[(i64, u32, i32)]) -> Vec<u8> {
    let mut reports = Reports::default();
    for &(time_ns, icao, lon_e7) in rows {
        let mut row: Row = ROW_EMPTY;
        row.time_ns = time_ns;
        row.icao = icao;
        row.lat_e7 = ORD.0;
        row.lon_e7 = lon_e7;
        reports_push(&mut reports, &row);
    }
    let mut payload = Vec::new();
    encode_payload(&mut payload, &reports, 0, rows.len()).unwrap();
    let mut frame = vec![0u8; payload.len() + 256];
    let n = oa_feed::encode_frame(
        &mut frame,
        1,
        oa_feed::FLAG_BYTES,
        1,
        frame_time_ns,
        frame_time_ns / 1_000_000,
        &payload,
    )
    .unwrap();
    frame.truncate(n);
    frame
}

fn raw_flagged_message(
    seq: u64,
    frame_time_ns: i64,
    row_time_ns: i64,
    addr: u32,
    lon_e7: i32,
    flags: u8,
) -> Vec<u8> {
    let mut reports = Reports::default();
    let mut row: Row = ROW_EMPTY;
    row.time_ns = row_time_ns;
    row.icao = addr;
    row.lat_e7 = ORD.0;
    row.lon_e7 = lon_e7;
    row.flags = flags;
    reports_push(&mut reports, &row);
    let mut payload = Vec::new();
    encode_payload(&mut payload, &reports, 0, 1).unwrap();
    let mut frame = vec![0u8; payload.len() + 256];
    let n = oa_feed::encode_frame(
        &mut frame,
        1,
        oa_feed::FLAG_BYTES,
        seq,
        frame_time_ns,
        frame_time_ns / 1_000_000,
        &payload,
    )
    .unwrap();
    frame.truncate(n);
    frame
}

fn raw_cli_args(
    snapshot: &std::path::Path,
    source: &std::path::Path,
    out: &std::path::Path,
    provenance: &str,
) -> Vec<String> {
    let mut args_out = cli_args(snapshot, source, out, &[]);
    let start = args_out.iter().position(|v| v == "--start").unwrap();
    args_out[start + 1] = "1794772809".into();
    let duration = args_out.iter().position(|v| v == "--duration-s").unwrap();
    args_out[duration + 1] = "2".into();
    let step = args_out.iter().position(|v| v == "--step-s").unwrap();
    args_out[step + 1] = "0.5".into();
    args_out.extend(args(&["--raw-only", "--raw-receipt", provenance]));
    args_out
}

fn raw_hashes(out: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(out.join("hashes.txt"))
        .unwrap()
        .lines()
        .map(|line| line.split(' ').nth(2).unwrap().to_owned())
        .collect()
}

// REQ: OA-DSP-076
#[test]
fn overwrite_is_locked_before_deletion_and_input_output_aliases_are_refused() {
    let dir = tmp("raw-overwrite-lock-and-collision");
    let (snap, clip) = write_inputs(&dir);
    let out = dir.join("output");
    std::fs::create_dir(&out).unwrap();
    let mut active = Publisher::open(&out, 4, false).unwrap();
    active.publish_frame(0, b"active-complete-frame").unwrap();
    let original_frame = std::fs::read(out.join("frame-0000.ppm")).unwrap();

    let mut overwrite = raw_cli_args(&snap, &clip, &out, "recorded");
    overwrite.extend(args(&["--overwrite"]));
    let (result, said) = run_text(&overwrite);
    assert!(result.is_err(), "{said}");
    assert!(
        said.contains("another publisher owns this output directory"),
        "{said}"
    );
    assert_eq!(
        std::fs::read(out.join("frame-0000.ppm")).unwrap(),
        original_frame
    );

    drop(active);
    let alias_out = dir.join("input-alias-output");
    std::fs::create_dir(&alias_out).unwrap();
    let aliased_clip = alias_out.join("hashes.txt");
    std::fs::copy(&clip, &aliased_clip).unwrap();
    let original_clip = std::fs::read(&aliased_clip).unwrap();
    let mut collision = raw_cli_args(&snap, &aliased_clip, &alias_out, "recorded");
    collision.extend(args(&["--overwrite"]));
    let (result, said) = run_text(&collision);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("collides with generated output"), "{said}");
    assert_eq!(std::fs::read(&aliased_clip).unwrap(), original_clip);
    assert!(!alias_out.join("frame-0000.ppm").exists(), "{said}");
}

// REQ: OA-DSP-076
#[test]
fn oversized_overwrite_directory_is_refused_before_any_owned_file_is_removed() {
    let dir = tmp("raw-overwrite-bounded-preflight");
    let (snap, clip) = write_inputs(&dir);
    let out = dir.join("output");
    std::fs::create_dir(&out).unwrap();
    let owned = out.join("frame-0000.ppm");
    std::fs::write(&owned, b"keep this prior output").unwrap();
    for index in 0..10_010 {
        std::fs::File::create(out.join(format!("unrelated-{index:05}"))).unwrap();
    }
    let mut overwrite = raw_cli_args(&snap, &clip, &out, "recorded");
    overwrite.extend(args(&["--overwrite"]));
    let (result, said) = run_text(&overwrite);
    assert!(result.is_err(), "{said}");
    assert!(
        said.contains("output directory exceeds its bounded entry limit"),
        "{said}"
    );
    assert_eq!(std::fs::read(&owned).unwrap(), b"keep this prior output");
}

// REQ: OA-DSP-072
#[test]
fn raw_only_cli_applies_observation_and_declared_receipt_cutoffs() {
    let dir = tmp("replay-raw-receipt");
    let (snap, _) = write_inputs(&dir);
    let a_time = T0 + 9 * S;
    let b_time = T0 + 9 * S + S / 2;
    let b_received = T0 + 10 * S + S / 2;
    let mut bytes = raw_message(a_time, a_time, 0xA00001, ORD.1);
    bytes.extend_from_slice(&raw_message(b_received, b_time, 0xA00001, ORD.1 + 300_000));
    let clip = dir.join("late.oaf");
    std::fs::write(&clip, bytes).unwrap();
    let base_clip = dir.join("base.oaf");
    std::fs::write(&base_clip, raw_message(a_time, a_time, 0xA00001, ORD.1)).unwrap();
    let (base, said) = run_text(&raw_cli_args(
        &snap,
        &base_clip,
        &dir.join("base"),
        "recorded",
    ));
    assert!(base.is_ok(), "{said}");
    let (recorded, said) = run_text(&raw_cli_args(
        &snap,
        &clip,
        &dir.join("recorded"),
        "recorded",
    ));
    assert!(recorded.is_ok(), "{said}");
    assert!(
        said.contains("caller-declared recorded OAF frame receipt timestamp"),
        "{said}"
    );
    let recorded_hashes = raw_hashes(&dir.join("recorded"));
    let base_hashes = raw_hashes(&dir.join("base"));
    assert_eq!(recorded_hashes[0], base_hashes[0]);
    assert_eq!(recorded_hashes[1], base_hashes[1]);
    assert_eq!(
        recorded_hashes[2], base_hashes[2],
        "late receipt is unavailable at the pre-receipt frame t=10"
    );
    assert_ne!(
        recorded_hashes[3], base_hashes[3],
        "inclusive receipt cutoff admits B exactly at t=10.5"
    );

    let (archive, said) = run_text(&raw_cli_args(
        &snap,
        &clip,
        &dir.join("archive"),
        "archive-reconstructed",
    ));
    assert!(archive.is_ok(), "{said}");
    assert!(said.contains("maximum row observation time"), "{said}");
    let archive_hashes = raw_hashes(&dir.join("archive"));
    assert_eq!(archive_hashes[0], base_hashes[0]);
    assert_ne!(
        archive_hashes[1], base_hashes[1],
        "declared archive proxy admits B exactly at the observation boundary t=9.5"
    );
    assert!(said.contains("RAW SURVEILLANCE ONLY"), "{said}");
}

// A witness file that is not UTF-8 is refused naming the file and the line of its first bad byte.
// REQ: OA-SCP-200, OA-DSP-074
#[test]
fn raw_replay_witness_that_is_not_utf8_is_refused_naming_file_and_line() {
    let dir = tmp("raw-witness-not-utf8");
    let (snap, _) = write_inputs(&dir);
    let clip = dir.join("regional.oaf");
    let first = raw_message(T0 + 9 * S, T0 + 9 * S, 0xA00071, ORD.1);
    std::fs::write(&clip, first).unwrap();
    let witness = dir.join("bad.oarw");
    std::fs::write(&witness, b"OARW001\nsnapshot\n\xFF\n\xC0\xAF\n").unwrap();
    let mut verify_args = raw_cli_args(&snap, &clip, &dir.join("out"), "recorded");
    verify_args.extend(args(&["--verify-raw-witness", witness.to_str().unwrap()]));
    let (verified, said) = run_text(&verify_args);
    assert!(verified.is_err(), "{said}");
    assert!(
        said.contains(&format!(
            "raw witness: {}: line 3 is not UTF-8",
            witness.display()
        )),
        "{said}"
    );
}

// REQ: OA-SCP-200, OA-DSP-074
#[test]
fn raw_replay_witness_verifies_restart_prefix_and_fails_closed_on_damage_or_mismatch() {
    let dir = tmp("raw-restart-witness");
    let (snap, _) = write_inputs(&dir);
    let clip = dir.join("regional.oaf");
    let first = raw_message(T0 + 9 * S, T0 + 9 * S, 0xA00071, ORD.1);
    let second = raw_message(T0 + 10 * S, T0 + 10 * S, 0xA00071, ORD.1 + 10_000);
    std::fs::write(&clip, [first, second].concat()).unwrap();

    let witness = dir.join("restart.oarw");
    let mut write_args = raw_cli_args(&snap, &clip, &dir.join("first"), "recorded");
    write_args.extend(args(&["--raw-witness-out", witness.to_str().unwrap()]));
    let (written, said) = run_text(&write_args);
    assert!(written.is_ok(), "{said}");
    let original_hashes = raw_hashes(&dir.join("first"));
    assert_eq!(
        std::fs::read(dir.join("restart.oarw.oarw-partial")).unwrap(),
        std::fs::read(&witness).unwrap()
    );
    assert!(
        said.contains("integrity checksum; not authenticated"),
        "{said}"
    );

    // A closed witness from the full run permits publication recovery after only a completed
    // prefix was left behind. The input and every output byte are recomputed from frame zero.
    let resumed_dir = dir.join("resumed-prefix");
    std::fs::create_dir(&resumed_dir).unwrap();
    std::fs::copy(
        dir.join("first/frame-0000.ppm"),
        resumed_dir.join("frame-0000.ppm"),
    )
    .unwrap();
    let mut resume_args = raw_cli_args(&snap, &clip, &resumed_dir, "recorded");
    resume_args.extend(args(&[
        "--verify-raw-witness",
        witness.to_str().unwrap(),
        "--resume-raw-publication",
    ]));
    let (resumed, said) = run_text(&resume_args);
    assert!(resumed.is_ok(), "{said}");
    assert_eq!(raw_hashes(&resumed_dir), original_hashes);
    for index in 0..original_hashes.len() {
        assert_eq!(
            std::fs::read(resumed_dir.join(format!("frame-{index:04}.ppm"))).unwrap(),
            std::fs::read(dir.join(format!("first/frame-{index:04}.ppm"))).unwrap()
        );
    }

    let truncated_dir = dir.join("truncated-prefix");
    std::fs::create_dir(&truncated_dir).unwrap();
    std::fs::write(truncated_dir.join("frame-0000.ppm"), b"partial PPM").unwrap();
    let mut truncated_args = raw_cli_args(&snap, &clip, &truncated_dir, "recorded");
    truncated_args.extend(args(&[
        "--verify-raw-witness",
        witness.to_str().unwrap(),
        "--resume-raw-publication",
    ]));
    let (truncated, said) = run_text(&truncated_args);
    assert!(truncated.is_err(), "{said}");
    assert!(said.contains("wrong size"), "{said}");
    assert_eq!(
        std::fs::read(truncated_dir.join("frame-0000.ppm")).unwrap(),
        b"partial PPM"
    );

    let mut verify_args = raw_cli_args(&snap, &clip, &dir.join("restarted"), "recorded");
    verify_args.extend(args(&["--verify-raw-witness", witness.to_str().unwrap()]));
    let (verified, said) = run_text(&verify_args);
    assert!(verified.is_ok(), "{said}");
    assert!(
        said.contains("verified exact ordered frame hashes"),
        "{said}"
    );
    assert_eq!(raw_hashes(&dir.join("restarted")), original_hashes);

    // Simulate a crash after the synced recovery copy existed and while the final copy was
    // incomplete. The final name is refused; the explicitly selected partial verifies normally.
    let interrupted = dir.join("interrupted.oarw");
    let partial_name = format!(
        "{}.oarw-partial",
        interrupted.file_name().unwrap().to_string_lossy()
    );
    let interrupted_partial = interrupted.with_file_name(partial_name);
    std::fs::write(&interrupted_partial, std::fs::read(&witness).unwrap()).unwrap();
    std::fs::write(&interrupted, b"OARW001\nsnapshot").unwrap();
    let mut incomplete_final = raw_cli_args(&snap, &clip, &dir.join("interrupted-out"), "recorded");
    incomplete_final.extend(args(&[
        "--verify-raw-witness",
        interrupted.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&incomplete_final);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("checksum"), "{said}");
    assert!(!dir.join("interrupted-out").exists(), "{said}");
    let mut recover_partial =
        raw_cli_args(&snap, &clip, &dir.join("partial-recovered"), "recorded");
    recover_partial.extend(args(&[
        "--verify-raw-witness",
        interrupted_partial.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&recover_partial);
    assert!(result.is_ok(), "{said}");
    assert_eq!(raw_hashes(&dir.join("partial-recovered")), original_hashes);

    let existing = dir.join("already-there.oarw");
    std::fs::write(&existing, b"preserve this file").unwrap();
    let mut no_overwrite = raw_cli_args(&snap, &clip, &dir.join("existing-out"), "recorded");
    no_overwrite.extend(args(&["--raw-witness-out", existing.to_str().unwrap()]));
    let (result, said) = run_text(&no_overwrite);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("witness output never overwrites"), "{said}");
    assert_eq!(std::fs::read(&existing).unwrap(), b"preserve this file");
    assert!(!dir.join("existing-out").exists(), "{said}");

    let collision_out = dir.join("collision-out");
    let collision_witness = collision_out.join("hashes.txt");
    let mut output_collision = raw_cli_args(&snap, &clip, &collision_out, "recorded");
    output_collision.extend(args(&[
        "--raw-witness-out",
        collision_witness.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&output_collision);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("collides with generated output"), "{said}");
    assert!(!collision_out.exists(), "{said}");

    let frame_collision_out = dir.join("frame-collision-out");
    let frame_collision_witness = frame_collision_out.join("frame-0000.ppm");
    let mut frame_collision = raw_cli_args(&snap, &clip, &frame_collision_out, "recorded");
    frame_collision.extend(args(&[
        "--raw-witness-out",
        frame_collision_witness.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&frame_collision);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("collides with generated output"), "{said}");
    assert!(!frame_collision_out.exists(), "{said}");

    // A symlink followed by .. resolves through the link's real parent, not its lexical one.
    // Collision preflight must run before --overwrite can create any ordinary replay output.
    let real_output = dir.join("symlink-collision-output");
    std::fs::create_dir_all(real_output.join("inner")).unwrap();
    let alias = dir.join("symlink-collision-alias");
    std::os::unix::fs::symlink(real_output.join("inner"), &alias).unwrap();
    let aliased_witness = alias.join("..").join("hashes.txt");
    let mut alias_collision = raw_cli_args(&snap, &clip, &real_output, "recorded");
    alias_collision.extend(args(&[
        "--overwrite",
        "--raw-witness-out",
        aliased_witness.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&alias_collision);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("collides with generated output"), "{said}");
    assert!(!real_output.join("hashes.txt").exists(), "{said}");
    assert!(real_output.join("inner").is_dir(), "{said}");

    let partial_collision_out = dir.join("partial-collision-out");
    let partial_collision_witness = dir.join("partial-collision.oarw");
    let partial_collision = dir.join("partial-collision.oarw.oarw-partial");
    std::fs::write(&partial_collision, b"keep partial collision").unwrap();
    let mut partial_collision_args = raw_cli_args(&snap, &clip, &partial_collision_out, "recorded");
    partial_collision_args.extend(args(&[
        "--raw-witness-out",
        partial_collision_witness.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&partial_collision_args);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("witness output never overwrites"), "{said}");
    assert_eq!(
        std::fs::read(&partial_collision).unwrap(),
        b"keep partial collision"
    );
    assert!(!partial_collision_out.exists(), "{said}");

    let overwrite_dir = dir.join("verify-overwrite");
    std::fs::create_dir_all(&overwrite_dir).unwrap();
    let in_overwrite = overwrite_dir.join("hashes.txt");
    std::fs::copy(&witness, &in_overwrite).unwrap();
    let mut verify_overwrite = raw_cli_args(&snap, &clip, &overwrite_dir, "recorded");
    verify_overwrite.extend(args(&[
        "--verify-raw-witness",
        in_overwrite.to_str().unwrap(),
        "--overwrite",
    ]));
    let (result, said) = run_text(&verify_overwrite);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("read-only"), "{said}");
    assert_eq!(
        std::fs::read(&in_overwrite).unwrap(),
        std::fs::read(&witness).unwrap()
    );

    let corrupt = dir.join("corrupt.oarw");
    let mut damaged = std::fs::read(&witness).unwrap();
    damaged[10] ^= 1;
    std::fs::write(&corrupt, damaged).unwrap();
    let mut bad_args = raw_cli_args(&snap, &clip, &dir.join("corrupt-out"), "recorded");
    bad_args.extend(args(&["--verify-raw-witness", corrupt.to_str().unwrap()]));
    let (result, said) = run_text(&bad_args);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("checksum mismatch"), "{said}");
    assert!(!dir.join("corrupt-out").exists(), "{said}");

    let mut malformed = std::fs::read_to_string(&witness).unwrap();
    malformed = malformed.replacen("sha256 ", "unknown-field\nsha256 ", 1);
    let (body, _) = malformed.split_once("sha256 ").unwrap();
    let checksum = oa_sha256::sha256(body.as_bytes());
    malformed = format!("{body}sha256 {}\n", oa_sha256::to_hex(&checksum));
    let malformed_path = dir.join("malformed.oarw");
    std::fs::write(&malformed_path, malformed).unwrap();
    let mut malformed_args = raw_cli_args(&snap, &clip, &dir.join("malformed-out"), "recorded");
    malformed_args.extend(args(&[
        "--verify-raw-witness",
        malformed_path.to_str().unwrap(),
    ]));
    let (result, said) = run_text(&malformed_args);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("unexpected body fields"), "{said}");
    assert!(!dir.join("malformed-out").exists(), "{said}");

    let mut different_settings = raw_cli_args(&snap, &clip, &dir.join("settings-out"), "recorded");
    let centre = different_settings
        .iter()
        .position(|arg| arg == "--centre")
        .unwrap();
    different_settings[centre + 1] = "41.9786,-87.9047".into();
    different_settings.extend(args(&["--verify-raw-witness", witness.to_str().unwrap()]));
    let (result, said) = run_text(&different_settings);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("settings differ"), "{said}");
    assert!(!dir.join("settings-out").exists(), "{said}");

    let mut changed_settings_with_prefix = raw_cli_args(&snap, &clip, &resumed_dir, "recorded");
    let centre = changed_settings_with_prefix
        .iter()
        .position(|arg| arg == "--centre")
        .unwrap();
    changed_settings_with_prefix[centre + 1] = "41.9786,-87.9047".into();
    changed_settings_with_prefix.extend(args(&[
        "--verify-raw-witness",
        witness.to_str().unwrap(),
        "--resume-raw-publication",
    ]));
    let (result, said) = run_text(&changed_settings_with_prefix);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("settings differ"), "{said}");
    assert_eq!(raw_hashes(&resumed_dir), original_hashes);

    let changed_clip = dir.join("changed.oaf");
    let mut changed_bytes = std::fs::read(&clip).unwrap();
    changed_bytes.push(0);
    std::fs::write(&changed_clip, changed_bytes).unwrap();
    let mut different_source =
        raw_cli_args(&snap, &changed_clip, &dir.join("source-out"), "recorded");
    different_source.extend(args(&["--verify-raw-witness", witness.to_str().unwrap()]));
    let (result, said) = run_text(&different_source);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("source"), "{said}");
    assert!(!dir.join("source-out").exists(), "{said}");

    let mut different_receipt = raw_cli_args(
        &snap,
        &clip,
        &dir.join("receipt-out"),
        "archive-reconstructed",
    );
    different_receipt.extend(args(&["--verify-raw-witness", witness.to_str().unwrap()]));
    let (result, said) = run_text(&different_receipt);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("receipt basis"), "{said}");
    assert!(!dir.join("receipt-out").exists(), "{said}");

    let changed_snapshot = dir.join("changed-snapshot.bin");
    let mut changed_model = model();
    changed_model.meta.nasr_sha256 = [9; 32];
    let snapshot_bytes = oa_airspace::snapshot::encode(&changed_model).unwrap();
    std::fs::write(&changed_snapshot, snapshot_bytes).unwrap();
    let mut different_snapshot = raw_cli_args(
        &changed_snapshot,
        &clip,
        &dir.join("snapshot-out"),
        "recorded",
    );
    different_snapshot.extend(args(&["--verify-raw-witness", witness.to_str().unwrap()]));
    let (result, said) = run_text(&different_snapshot);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("snapshot"), "{said}");
    assert!(!dir.join("snapshot-out").exists(), "{said}");

    // Change a frame digest and recompute the outer checksum. Metadata and framing remain
    // structurally valid, so verification must catch the exact ordered replay mismatch.
    let mut frame_mismatch = std::fs::read_to_string(&witness).unwrap();
    let first_frame = frame_mismatch
        .lines()
        .find(|line| line.starts_with("frame 0 "))
        .unwrap()
        .to_owned();
    let fields: Vec<_> = first_frame.split(' ').collect();
    let replacement = format!("frame 0 {} {}", fields[2], "0".repeat(64));
    frame_mismatch = frame_mismatch.replacen(&first_frame, &replacement, 1);
    let (body, _) = frame_mismatch.split_once("sha256 ").unwrap();
    let checksum = oa_sha256::sha256(body.as_bytes());
    frame_mismatch = format!("{body}sha256 {}\n", oa_sha256::to_hex(&checksum));
    let altered = dir.join("altered-frame.oarw");
    std::fs::write(&altered, frame_mismatch).unwrap();
    let mut mismatch_args = raw_cli_args(&snap, &clip, &dir.join("mismatch-out"), "recorded");
    mismatch_args.extend(args(&["--verify-raw-witness", altered.to_str().unwrap()]));
    let (result, said) = run_text(&mismatch_args);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("replay prefix differs at frame 0"), "{said}");
    assert!(
        said.contains("earlier matching frames may already be published"),
        "{said}"
    );
}

// REQ: OA-DSP-072
#[test]
fn raw_only_cli_shows_a_flagged_fix_and_does_not_conflict_on_a_same_time_flag_difference() {
    let dir = tmp("raw-after-gap");
    let (snap, _) = write_inputs(&dir);
    let addr = 0xA00031;
    let mut bytes = Vec::new();
    for frame in [
        raw_flagged_message(1, T0 + 8 * S, T0 + 8 * S, addr, ORD.1, 0),
        raw_flagged_message(
            2,
            T0 + 9 * S,
            T0 + 9 * S,
            addr,
            ORD.1 + 100,
            oa_adsb::F_STALE,
        ),
        // Same observation time and payload as the flagged row, received later. The flag marks
        // the gap before a fix, not its quality, so the pair is a duplicate, not a conflict.
        raw_flagged_message(3, T0 + 9 * S + S / 2, T0 + 9 * S, addr, ORD.1 + 100, 0),
        raw_flagged_message(
            4,
            T0 + 10 * S + S / 2,
            T0 + 10 * S + S / 2,
            addr,
            ORD.1 + 200,
            0,
        ),
    ] {
        bytes.extend(frame);
    }
    let source = dir.join("after-gap.oaf");
    std::fs::write(&source, bytes).unwrap();
    let out_dir = dir.join("out");
    let mut args_out = raw_cli_args(&snap, &source, &out_dir, "recorded");
    let start = args_out
        .iter()
        .position(|value| value == "--start")
        .unwrap();
    args_out[start + 1] = "1794772808.5".into();
    let duration = args_out
        .iter()
        .position(|value| value == "--duration-s")
        .unwrap();
    args_out[duration + 1] = "2.5".into();
    args_out.extend(args(&["--allow-loss"]));

    let mut report = Vec::new();
    cli::run(&args_out, &mut report).unwrap();
    let report = String::from_utf8(report).unwrap();
    assert!(report.contains("display  totals over 5 frames"), "{report}");
    assert!(
        report.contains("5 target admissions; 5 targets drawn"),
        "{report}"
    );
    assert!(
        report.contains("3 address groups whose newest fix followed a gap (shown, not loss); 0 age-stale address groups (age > 3 s); 0 contradictory same-time address groups"),
        "{report}"
    );
    assert!(
        report.contains("7 observation visits withheld for later receipt"),
        "{report}"
    );
}

/// Runs the raw-only command over `frames` (clip frame bytes) for `count` frames from `start` Unix
/// seconds, `step` seconds apart; the report text and the frame hashes.
fn raw_run(
    name: &str,
    frames: Vec<Vec<u8>>,
    start: &str,
    step: &str,
    duration: &str,
) -> (String, Vec<String>) {
    let dir = tmp(name);
    let (snap, _) = write_inputs(&dir);
    let source = dir.join("source.oaf");
    std::fs::write(&source, frames.concat()).unwrap();
    let out_dir = dir.join("out");
    let mut a = raw_cli_args(&snap, &source, &out_dir, "recorded");
    for (flag, value) in [
        ("--start", start),
        ("--step-s", step),
        ("--duration-s", duration),
    ] {
        let at = a.iter().position(|v| v == flag).unwrap();
        a[at + 1] = value.into();
    }
    let mut report = Vec::new();
    cli::run(&a, &mut report).unwrap();
    (String::from_utf8(report).unwrap(), raw_hashes(&out_dir))
}

// REQ: OA-DSP-072
#[test]
fn raw_only_draws_the_newest_fix_when_it_follows_a_gap_and_counts_it() {
    let addr = 0xA00041;
    // One frame at T0 + 9.5 s. The older row (T0 + 8 s) is unflagged; the newest (T0 + 9 s, 1.5 s
    // old, inside the 3 s limit) carries F_STALE, the gap flag, and is 100 units east.
    let flagged = vec![
        raw_flagged_message(1, T0 + 8 * S, T0 + 8 * S, addr, ORD.1, 0),
        raw_flagged_message(
            2,
            T0 + 9 * S,
            T0 + 9 * S,
            addr,
            ORD.1 + 100,
            oa_adsb::F_STALE,
        ),
    ];
    let (report, hashes) = raw_run(
        "raw-after-gap-newest",
        flagged,
        "1794772809.5",
        "0.5",
        "0.5",
    );
    // One frame, one address: 1 admission and 1 drawn, 1 group after a gap, nothing excluded,
    // no conflict and no age-stale group.
    assert!(report.contains("display  totals over 1 frames"), "{report}");
    assert!(
        report.contains("1 target admissions; 1 targets drawn"),
        "{report}"
    );
    assert!(
        report.contains("1 address groups whose newest fix followed a gap (shown, not loss); 0 age-stale address groups (age > 3 s); 0 contradictory"),
        "{report}"
    );
    assert!(report.contains("loss     none"), "{report}");
    // The same clip with the newest row unflagged draws the same picture: the flagged position is
    // the one shown.
    let plain = vec![
        raw_flagged_message(1, T0 + 8 * S, T0 + 8 * S, addr, ORD.1, 0),
        raw_flagged_message(2, T0 + 9 * S, T0 + 9 * S, addr, ORD.1 + 100, 0),
    ];
    let (plain_report, plain_hashes) =
        raw_run("raw-after-gap-plain", plain, "1794772809.5", "0.5", "0.5");
    assert!(
        plain_report.contains("0 address groups whose newest fix followed a gap"),
        "{plain_report}"
    );
    assert_eq!(hashes, plain_hashes);
}

// REQ: OA-DSP-072
#[test]
fn raw_only_draws_an_aircraft_whose_every_row_carries_the_flag() {
    let addr = 0xA00042;
    // Rows 21 s apart (T0 + 9 s and T0 + 30 s), as for an aircraft reporting less often than
    // every 20 s: every row has F_STALE. Frames at T0 + 9.5 s and T0 + 30.5 s (step 21 s, duration
    // 42 s: two whole steps) each see a 0.5 s old flagged row.
    let frames = vec![
        raw_flagged_message(1, T0 + 9 * S, T0 + 9 * S, addr, ORD.1, oa_adsb::F_STALE),
        raw_flagged_message(
            2,
            T0 + 30 * S,
            T0 + 30 * S,
            addr,
            ORD.1 + 300,
            oa_adsb::F_STALE,
        ),
    ];
    let (report, _) = raw_run("raw-every-row-flagged", frames, "1794772809.5", "21", "42");
    // 2 frames, 2 admissions, both drawn, both after a gap, no loss.
    assert!(report.contains("display  totals over 2 frames"), "{report}");
    assert!(
        report.contains("2 target admissions; 2 targets drawn"),
        "{report}"
    );
    assert!(
        report.contains("2 address groups whose newest fix followed a gap (shown, not loss)"),
        "{report}"
    );
    assert!(report.contains("loss     none"), "{report}");
}

// REQ: OA-DSP-072
#[test]
fn raw_only_same_time_rows_that_differ_only_in_the_flag_are_not_a_conflict() {
    let addr = 0xA00043;
    // Two rows at T0 + 9 s with the same position, one flagged and one not, received 0.1 s apart;
    // one frame at T0 + 9.5 s sees both. Position and kinematics match, so they collapse as an
    // exact duplicate: 1 admission, 0 conflicts. The group counts once as after a gap.
    let frames = vec![
        raw_flagged_message(1, T0 + 9 * S, T0 + 9 * S, addr, ORD.1, oa_adsb::F_STALE),
        raw_flagged_message(2, T0 + 9 * S + S / 10, T0 + 9 * S, addr, ORD.1, 0),
    ];
    let (report, _) = raw_run("raw-mixed-flags", frames, "1794772809.5", "0.5", "0.5");
    assert!(
        report.contains("1 target admissions; 1 targets drawn"),
        "{report}"
    );
    assert!(
        report.contains("1 address groups whose newest fix followed a gap (shown, not loss); 0 age-stale address groups (age > 3 s); 0 contradictory"),
        "{report}"
    );
    assert!(report.contains("loss     none"), "{report}");
}

// REQ: OA-DSP-072
#[test]
fn raw_only_archive_uses_the_latest_time_in_the_batch_and_recorded_counts_future_rows() {
    let dir = tmp("raw-replay-batch");
    let (snap, _) = write_inputs(&dir);
    let start = T0 + 9 * S;
    let base_frame = raw_message(start, start, 0xA00001, ORD.1);
    let batch = raw_message_rows(
        start + S / 4,
        &[
            (start + S / 2, 0xA00002, ORD.1 + 300_000),
            (start + S, 0xA00003, ORD.1 - 300_000),
        ],
    );
    let base_clip = dir.join("base.oaf");
    let clip = dir.join("batch.oaf");
    std::fs::write(&base_clip, &base_frame).unwrap();
    std::fs::write(&clip, [base_frame, batch].concat()).unwrap();
    let base_out = dir.join("base");
    let recorded_out = dir.join("recorded");
    let archive_out = dir.join("archive");
    let (result, said) = run_text(&raw_cli_args(&snap, &base_clip, &base_out, "recorded"));
    assert!(result.is_ok(), "{said}");
    let (result, said) = run_text(&raw_cli_args(&snap, &clip, &recorded_out, "recorded"));
    assert!(result.is_ok(), "{said}");
    assert!(said.contains("1 future at frame time"), "{said}");
    let (result, said) = run_text(&raw_cli_args(
        &snap,
        &clip,
        &archive_out,
        "archive-reconstructed",
    ));
    assert!(result.is_ok(), "{said}");
    assert!(said.contains("0 future at frame time"), "{said}");
    let base = raw_hashes(&base_out);
    let recorded = raw_hashes(&recorded_out);
    let archive = raw_hashes(&archive_out);
    assert_eq!(
        base[1], archive[1],
        "batch still unavailable in archive mode"
    );
    assert_ne!(base[1], recorded[1], "first row present in recorded mode");
    assert_ne!(base[2], archive[2], "batch now available in archive mode");
    assert_eq!(recorded[2..], archive[2..]);
}

// REQ: OA-DSP-072
#[test]
fn raw_only_recorded_receipt_clock_regression_refuses_the_picture() {
    let dir = tmp("raw-replay-clock-regression");
    let (snap, _) = write_inputs(&dir);
    let start = T0 + 9 * S;
    let clip = dir.join("clock-regression.oaf");
    let frames = [
        raw_message(start, start, 0xA00001, ORD.1),
        raw_message(start + S, start + S, 0xA00002, ORD.1),
        raw_message(start + S / 2, start + S / 2, 0xA00003, ORD.1),
    ];
    std::fs::write(&clip, frames.concat()).unwrap();
    let recorded = dir.join("recorded");
    let (result, _) = run_text(&raw_cli_args(&snap, &clip, &recorded, "recorded"));
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("1 recorded receipt clock regressions"),
        "{error}"
    );
    assert!(!recorded.exists());

    let archive = dir.join("archive");
    let (result, said) = run_text(&raw_cli_args(
        &snap,
        &clip,
        &archive,
        "archive-reconstructed",
    ));
    assert!(result.is_ok(), "{said}");
    assert_eq!(raw_hashes(&archive).len(), 4);
}

// REQ: OA-DSP-072
#[test]
fn raw_only_cli_returns_loss_for_a_contradictory_latest_observation() {
    let dir = tmp("raw-replay-conflict");
    let (snap, _) = write_inputs(&dir);
    let now = T0 + 9 * S;
    let clip = dir.join("conflict.oaf");
    std::fs::write(
        &clip,
        raw_message_rows(
            now,
            &[(now, 0xA00001, ORD.1), (now, 0xA00001, ORD.1 + 300_000)],
        ),
    )
    .unwrap();
    let out = dir.join("conflict");
    let (result, said) = run_text(&raw_cli_args(&snap, &clip, &out, "recorded"));
    assert!(matches!(result, Err(cli::CliError::Loss(_))), "{said}");
    assert!(
        said.contains("4 contradictory same-time address groups"),
        "{said}"
    );
    assert!(said.contains("0 targets drawn"), "{said}");
    assert!(
        said.contains("4 frames without fresh raw positions"),
        "{said}"
    );
    assert_eq!(raw_hashes(&out).len(), 4);

    let witness = dir.join("lossy.oarw");
    let mut accepted_loss = raw_cli_args(&snap, &clip, &dir.join("accepted-loss"), "recorded");
    accepted_loss.extend(args(&["--allow-loss", "--raw-witness-out"]));
    accepted_loss.push(witness.to_str().unwrap().to_owned());
    let (result, said) = run_text(&accepted_loss);
    assert!(result.is_err(), "{said}");
    assert!(said.contains("witness"), "{said}");
    assert!(
        !witness.exists(),
        "lossy evidence must not receive a witness"
    );
}

// REQ: OA-DSP-072
#[test]
fn raw_only_cli_counts_each_full_target_set_refusal_as_loss_once() {
    let dir = tmp("raw-replay-target-cap");
    let (snap, _) = write_inputs(&dir);
    let now = T0 + 9 * S;
    let clip = dir.join("two-targets.oaf");
    std::fs::write(
        &clip,
        raw_message_rows(
            now,
            &[(now, 0xA00001, ORD.1), (now, 0xA00002, ORD.1 + 300_000)],
        ),
    )
    .unwrap();
    let out = dir.join("limited");
    let mut cli_args = raw_cli_args(&snap, &clip, &out, "recorded");
    cli_args.extend(args(&["--max-targets", "1"]));
    let (result, said) = run_text(&cli_args);
    assert!(matches!(result, Err(cli::CliError::Loss(_))), "{said}");
    assert!(said.contains("4 targets drawn"), "{said}");
    assert!(said.contains("4 refused targets"), "{said}");
    assert!(
        said.contains("0 frames without fresh raw positions"),
        "{said}"
    );
    assert!(
        said.contains("loss     4 refused or unavailable raw-only work items"),
        "{said}"
    );
    assert_eq!(raw_hashes(&out).len(), 4);
}

// REQ: OA-DSP-072
#[test]
fn raw_only_cli_reports_summary_writer_failure() {
    let dir = tmp("raw-replay-report-writer");
    let (snap, _) = write_inputs(&dir);
    let now = T0 + 9 * S;
    let clip = dir.join("complete.oaf");
    std::fs::write(&clip, raw_message(now, now, 0xA00001, ORD.1)).unwrap();
    let out = dir.join("raw");
    let mut empty: [u8; 0] = [];
    let mut writer = std::io::Cursor::new(empty.as_mut_slice());
    let result = cli::run(&raw_cli_args(&snap, &clip, &out, "recorded"), &mut writer);
    let Err(cli::CliError::Failed(reason)) = result else {
        panic!("the raw run must detect a failed summary write");
    };
    assert!(reason.contains("write raw replay summary"), "{reason}");
    assert_eq!(raw_hashes(&out).len(), 4);
}

// REQ: OA-DSP-072
#[test]
fn raw_only_cli_refuses_an_oversize_clip_before_creating_outputs() {
    let dir = tmp("raw-replay-oversize");
    let (snap, _) = write_inputs(&dir);
    let clip = dir.join("oversize.oaf");
    std::fs::File::create(&clip)
        .unwrap()
        .set_len(cli::MAX_RAW_CLIP_BYTES + 1)
        .unwrap();
    let output = dir.join("raw");
    let (result, _) = run_text(&raw_cli_args(&snap, &clip, &output, "recorded"));
    let error = result.unwrap_err().to_string();
    assert!(error.contains("raw-only input limit"), "{error}");
    assert!(!output.exists());
}

// REQ: OA-DSP-072
#[test]
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn raw_only_cli_refuses_a_fifo_as_either_input_without_a_writer() {
    let dir = tmp("raw-replay-fifo");
    let (snap, oaf) = write_inputs(&dir);
    let clip = dir.join("pipe.oaf");
    assert!(std::process::Command::new("mkfifo")
        .arg(&clip)
        .status()
        .unwrap()
        .success());
    for (snapshot, source) in [(&snap, &clip), (&clip, &oaf)] {
        let output = dir.join("raw");
        let run = std::process::Command::new("timeout")
            .args(["2", env!("CARGO_BIN_EXE_oa-scope-replay")])
            .args(raw_cli_args(snapshot, source, &output, "recorded"))
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(1), "{error}");
        assert!(error.contains("not a regular file"), "{error}");
        assert!(!output.exists());
    }
}

fn run_text(a: &[String]) -> (Result<(), cli::CliError>, String) {
    let mut said = Vec::new();
    let r = cli::run(a, &mut said);
    let mut diagnostic = String::from_utf8(said).unwrap();
    // The executable prints returned errors on stderr. Retain that diagnostic alongside the
    // summary so negative tests inspect the actual error, not an empty stdout buffer.
    if let Err(error) = &r {
        diagnostic.push_str(&format!("\n{error}"));
    }
    (r, diagnostic)
}

// REQ: OA-DSP-051
#[test]
fn reject_frames_are_loss_and_status_frames_are_counted_not_loss() {
    let dir = tmp("replay-cli-kinds");
    let (snap, _) = write_inputs(&dir);
    let reject = clip_with(&dir, &frame_bytes(2, b"too long"));
    let (r, said) = run_text(&cli_args(&snap, &reject, &dir.join("a"), &[]));
    assert!(matches!(r, Err(cli::CliError::Loss(_))), "{said}");
    assert!(said.contains("1 reject frames"), "{said}");
    assert!(
        said.contains("clip reject frames (input refused upstream): 1"),
        "{said}"
    );
    let status = clip_with(&dir, &frame_bytes(3, b"state=up\ndelay_ms=0\n"));
    let (r, said) = run_text(&cli_args(&snap, &status, &dir.join("b"), &[]));
    assert!(r.is_ok(), "{said}");
    assert!(said.contains("1 status frames"), "{said}");
    assert!(said.contains("loss     none"), "{said}");
}

// REQ: OA-DSP-051
#[test]
fn undecodable_and_damaged_clip_frames_are_loss_at_the_command_line() {
    let dir = tmp("replay-cli-damaged");
    let (snap, _) = write_inputs(&dir);
    let undecodable = clip_with(&dir, &frame_bytes(1, b"this is not a payload"));
    let (r, said) = run_text(&cli_args(&snap, &undecodable, &dir.join("a"), &[]));
    assert!(matches!(r, Err(cli::CliError::Loss(_))), "{said}");
    assert!(said.contains("undecodable clip payloads: 1"), "{said}");
    // A frame whose bytes were damaged (the checksum no longer matches).
    let mut bad = frame_bytes(1, b"payload bytes");
    let last = bad.len() - 1;
    bad[last] ^= 0xFF;
    let damaged = clip_with(&dir, &bad);
    let (r, said) = run_text(&cli_args(&snap, &damaged, &dir.join("b"), &[]));
    assert!(matches!(r, Err(cli::CliError::Loss(_))), "{said}");
    assert!(said.contains("damaged clip frames: "), "{said}");
}

// REQ: OA-DSP-051
#[test]
fn the_binary_maps_a_loss_to_3_a_usage_error_to_2_and_a_failure_to_1() {
    let dir = tmp("replay-cli-exit");
    let (snap, oaf) = write_inputs(&dir);
    let bin = env!("CARGO_BIN_EXE_oa-scope-replay");
    let code = |a: Vec<String>| {
        std::process::Command::new(bin)
            .args(a)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(code(cli_args(&snap, &oaf, &dir.join("ok"), &[])), Some(0));
    assert_eq!(
        code(cli_args(
            &snap,
            &oaf,
            &dir.join("loss"),
            &["--max-targets", "1"]
        )),
        Some(3)
    );
    assert_eq!(code(args(&["--no-such-flag"])), Some(2));
    // The output directory of the first run is not empty: a failure.
    assert_eq!(code(cli_args(&snap, &oaf, &dir.join("ok"), &[])), Some(1));
}

// REQ: OA-DSP-050
#[test]
fn only_exact_output_names_are_ours_and_a_link_is_never_followed() {
    let dir = tmp("replay-cli-links");
    let (snap, oaf) = write_inputs(&dir);
    let out = dir.join("o");
    cli::run(&cli_args(&snap, &oaf, &out, &[]), &mut Vec::new()).unwrap();
    // Five digits and no digits are not ours.
    std::fs::write(out.join("frame-00007.ppm"), b"keep").unwrap();
    std::fs::write(out.join("frame-.ppm"), b"keep").unwrap();
    cli::run(
        &cli_args(&snap, &oaf, &out, &["--overwrite"]),
        &mut Vec::new(),
    )
    .unwrap();
    assert!(out.join("frame-00007.ppm").exists() && out.join("frame-.ppm").exists());
    // A link named like an output fails the run, and its target is untouched.
    let secret = dir.join("secret.txt");
    std::fs::write(&secret, b"secret").unwrap();
    std::fs::remove_file(out.join("frame-0001.ppm")).unwrap();
    std::os::unix::fs::symlink(&secret, out.join("frame-0001.ppm")).unwrap();
    let e = cli::run(
        &cli_args(&snap, &oaf, &out, &["--overwrite"]),
        &mut Vec::new(),
    )
    .unwrap_err();
    assert!(matches!(e, cli::CliError::Failed(_)), "{e}");
    assert!(e.to_string().contains("not a plain file"), "{e}");
    assert_eq!(std::fs::read(&secret).unwrap(), b"secret");
}

// REQ: OA-SEAL-014
#[test]
fn the_clip_reader_drops_sealed_window_frames_and_rows_and_counts_them() {
    // The list's window: 2026-11-19T23:45:00Z to 2026-11-23T00:32:00Z (the listed window widened by 15 minutes), Unix nanoseconds.
    const FROM: i64 = 1_795_131_900_000_000_000;
    const TO: i64 = 1_795_393_920_000_000_000;
    let dir = tmp("seal_window");
    // One frame per entry: (frame receive time, [row times]).
    let frames: [(i64, &[i64]); 4] = [
        // Received just before the window but carrying rows timed at from - 1 (kept), from and
        // to - 1 (dropped), and to (kept).
        (FROM - 1, &[FROM - 1, FROM, TO - 1, TO]),
        // Received in the window: the whole frame is dropped.
        (FROM, &[TO]),
        (TO - 1, &[TO]),
        (TO, &[TO + 1_000_000_000]),
    ];
    let mut bytes = Vec::new();
    for (i, (recv, times)) in frames.iter().enumerate() {
        let mut r = Reports::default();
        for (k, t) in times.iter().enumerate() {
            let mut row: Row = ROW_EMPTY;
            row.time_ns = *t;
            row.icao = 0xA00001 + k as u32;
            row.lat_e7 = ORD.0;
            row.lon_e7 = ORD.1;
            row.nic = 8;
            row.nac_p = 10;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
        }
        let mut payload = Vec::new();
        oa_adsb::encode_payload(&mut payload, &r, 0, times.len()).unwrap();
        let mut buf = vec![0u8; oa_feed::MAX_FRAME_LEN];
        let n = oa_feed::encode_frame(
            &mut buf,
            1,
            oa_feed::FLAG_BYTES,
            i as u64,
            *recv,
            recv / 1_000_000,
            &payload,
        )
        .unwrap();
        bytes.extend_from_slice(&buf[..n]);
    }
    let clip = dir.join("neutral-name.oaf");
    std::fs::write(&clip, bytes).unwrap();
    let (_, _, tr) = cli::track_window(&clip, FROM - 10, TO + 10_000_000_000, TO + 5, 0).unwrap();
    // Two frames by receive time (at from and at to - 1 ns), counted one each; and the frame
    // received at from - 1 ns, dropped whole for its rows timed in the window, its four rows
    // counted.
    assert_eq!(tr.sealed_window_dropped, 6);
    // Kept: the row at to + 1 s, in the frame received at to.
    assert_eq!(tr.reports, 1);
    // The decoder's counters hold only the frame that was kept: the dropped ones are in none.
    assert_eq!(
        (tr.decode.records, tr.decode.kept, tr.decode.dropped),
        (1, 1, 0)
    );
    // On every exit the count is given: a window that holds only sealed frames is an error, and
    // the count of what was dropped is still returned.
    let mut sealed = 0;
    let e = cli::track_window_counted(&clip, FROM, TO - 1, TO + 5, 0, &mut sealed).unwrap_err();
    assert!(e.to_string().contains("no reports in the window"), "{e}");
    // The two frames received in the window; the frame just before it is outside the read span.
    assert_eq!(sealed, 2);
}

// REQ: OA-SEAL-006
#[test]
fn a_sealed_snapshot_path_is_refused_by_the_guard_before_its_size_is_read() {
    let out = std::env::temp_dir().join(format!("oa-scope-seal-{}", std::process::id()));
    let a = cli_args(
        std::path::Path::new("/nonexistent/scds/stdds-20261119-holdout.bak"),
        std::path::Path::new("/nonexistent/clip.oaf"),
        &out,
        &[],
    );
    let e = cli::run(&a, &mut Vec::new()).unwrap_err().to_string();
    assert!(e.contains("OA-SEAL-001"), "{e}");
    let _ = std::fs::remove_dir_all(&out);
}

// REQ: OA-DSP-084
#[test]
fn a_conflict_that_includes_an_emergency_code_reaches_the_target_as_that_code() {
    // Derivation: the tracker's conflict byte is 1 for ordinary codes and 2 to 5 when 7600, 7700,
    // 7500, 7400 is among them; 6 is one above the largest and is not a valid identity (counted, not a
    // target). A conflict row has no single code (`NO_IDENT`) and a source time. The target in
    // the conflict state carries the emergency code, or `NO_IDENT` for level 1.
    for (level, expected) in [
        (1u8, u16::MAX),
        (2, 0o7600),
        (3, 0o7700),
        (4, 0o7500),
        (5, 0o7400),
    ] {
        let mut c = cols(1);
        c.ident_ns[0] = T0;
        c.ident_conflict[0] = level;
        let mut s = RowStore::default();
        let st = store_add(&mut s, &view(&c), i64::MIN).unwrap();
        assert_eq!((st.kept, st.invalid_identity), (1, 0), "{level}");
        let mut set = targets_new(1).unwrap();
        targets_at(
            &s,
            &Callsigns::default(),
            T0,
            &DEFAULT_CONVERT,
            &proj(),
            &mut set,
        );
        let t = targets_columns(&set);
        assert_eq!(t.ident[0], expected, "{level}");
        assert_eq!(t.ident_state[0], oa_display::traffic::IDENT_CONFLICT);
    }
    let mut c = cols(1);
    c.ident_ns[0] = T0;
    c.ident_conflict[0] = 6;
    let mut s = RowStore::default();
    let st = store_add(&mut s, &view(&c), i64::MIN).unwrap();
    assert_eq!((st.kept, st.invalid_identity), (0, 1));
}

// Every doubt the tracker flags reaches the display target as its own flag, none dropped and none
// turned into another: coast 1, radar disagreement 8, identity unconfirmed 16, uncertain 32,
// move unconfirmed 128, low quality 256 (the one that does not fit a byte) and the code conflict
// 512, which is the first row bit above the low byte and shows as the two-aircraft tag.
// REQ: OA-DSP-085
// REQ: OA-DSP-131
#[test]
fn every_tracker_doubt_flag_reaches_the_target_as_its_own_flag() {
    let pairs = [
        (O_COAST, RF_COAST, T_COAST),
        (O_RADAR_DISAGREES, RF_RADAR_DISAGREES, T_RADAR_DISAGREES),
        (
            O_IDENTITY_UNCONFIRMED,
            RF_IDENTITY_UNCONFIRMED,
            T_IDENTITY_UNCONFIRMED,
        ),
        (O_UNCERTAIN, RF_UNCERTAIN, T_UNCERTAIN),
        (O_MOVE_UNCONFIRMED, RF_MOVE_UNCONFIRMED, T_MOVE_UNCONFIRMED),
        (O_LOW_QUALITY, RF_LOW_QUALITY, T_LOW_QUALITY),
        (O_CODE_CONFLICT, RF_CODE_CONFLICT, T_TWO_AIRCRAFT),
    ];
    assert_eq!(O_LOW_QUALITY, 256, "the flag that needs more than a byte");
    assert_eq!(O_CODE_CONFLICT, 512);
    assert_eq!(RF_CODE_CONFLICT, 256, "above the low byte of a row");
    let mut o = output_new(8);
    for (k, (tracker, row, _)) in pairs.iter().enumerate() {
        assert_eq!(row_flags(*tracker), *row, "{tracker}");
        push(
            &mut o,
            T0,
            k as u32 + 1,
            ORD,
            (0.0, 0.0),
            f32::NAN,
            COV,
            O_TICK | tracker,
        );
    }
    // Together they are the seven row bits, and the tick and altitude bits are not doubts.
    let every = pairs
        .iter()
        .fold(0u16, |bits, (tracker, _, _)| bits | tracker);
    assert_eq!(
        row_flags(every | O_TICK | O_HAS_ALT),
        RF_COAST
            | RF_RADAR_DISAGREES
            | RF_IDENTITY_UNCONFIRMED
            | RF_UNCERTAIN
            | RF_MOVE_UNCONFIRMED
            | RF_LOW_QUALITY
            | RF_CODE_CONFLICT
            | RF_HAS_ALT
    );
    assert_eq!(row_flags(O_TICK), 0);
    // The row bits are seven different bits of a 16-bit field.
    let bits = pairs.iter().fold(0u16, |bits, (_, row, _)| bits | row);
    assert_eq!(bits.count_ones(), 7);

    let store = store_of(&o);
    let mut set = targets_new(8).unwrap();
    let st = targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!(st.added, 7);
    // Address order is the order pushed: one target for each doubt, with that flag alone.
    let shown = targets_columns(&set);
    let expected: Vec<u16> = pairs.iter().map(|(_, _, target)| *target).collect();
    assert_eq!(shown.flags, expected.as_slice());
}

// The radars-split flag (1024, above the low byte) shows as the same two-aircraft tag as the code
// conflict, on its own row bit, and a row with neither shows none.
// REQ: OA-DSP-131
// REQ: OA-TRK-431
#[test]
fn the_radars_split_flag_shows_as_the_two_aircraft_tag() {
    assert_eq!(O_RADARS_SPLIT, 1024);
    assert_eq!(row_flags(O_RADARS_SPLIT), RF_CODE_CONFLICT);
    assert_eq!(
        row_flags(O_RADARS_SPLIT | O_TICK | O_HAS_ALT),
        RF_CODE_CONFLICT | RF_HAS_ALT
    );
    assert_eq!(row_flags(O_TICK), 0);
    let mut o = output_new(8);
    for (k, tracker) in [0u16, O_RADARS_SPLIT, O_CODE_CONFLICT].iter().enumerate() {
        push(
            &mut o,
            T0,
            k as u32 + 1,
            ORD,
            (0.0, 0.0),
            f32::NAN,
            COV,
            O_TICK | tracker,
        );
    }
    let store = store_of(&o);
    let mut set = targets_new(8).unwrap();
    targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    let shown = targets_columns(&set);
    assert_eq!(shown.flags, [0, T_TWO_AIRCRAFT, T_TWO_AIRCRAFT].as_slice());
}

// A tracker rate is shown only when the tracker stands behind it: the row has an altitude and the
// rate's standard deviation, the square root of its variance in (ft/s)^2, is at most 5 ft/s
// (RATE_KNOWN_MAX_STD_FPS). Variance 25.0 is exactly 5.0 ft/s: known; 25.5 is 5.05: unknown.
// The rate is rounded to a whole foot per minute (499.5 -> 500, -499.5 -> -500, halves away from
// zero) and held to the 16-bit range with -32768 kept for unknown.
// REQ: OA-DSP-086
#[test]
fn the_adapter_passes_a_known_rate_and_marks_every_other_one_unknown() {
    let has_alt = O_HAS_ALT | O_TICK;
    assert_eq!(row_vrate_fpm(has_alt, 1_500.0, 1.0), 1_500);
    assert_eq!(row_vrate_fpm(has_alt, -1_500.0, 1.0), -1_500);
    assert_eq!(row_vrate_fpm(has_alt, 0.0, 0.0), 0);
    assert_eq!(row_vrate_fpm(has_alt, 499.5, 25.0), 500);
    assert_eq!(row_vrate_fpm(has_alt, -499.5, 25.0), -500);
    assert_eq!(row_vrate_fpm(has_alt, 499.4, 25.0), 499);
    assert_eq!(row_vrate_fpm(has_alt, 1_000.0, 25.5), NO_VRATE);
    assert_eq!(row_vrate_fpm(has_alt, 1_000.0, f32::NAN), NO_VRATE);
    assert_eq!(row_vrate_fpm(has_alt, f32::NAN, 1.0), NO_VRATE);
    assert_eq!(row_vrate_fpm(has_alt, f32::INFINITY, 1.0), NO_VRATE);
    assert_eq!(row_vrate_fpm(O_TICK, 1_000.0, 1.0), NO_VRATE, "no altitude");
    assert_eq!(row_vrate_fpm(has_alt, 40_000.0, 1.0), i16::MAX);
    assert_eq!(row_vrate_fpm(has_alt, -40_000.0, 1.0), -i16::MAX);
    assert_ne!(row_vrate_fpm(has_alt, -40_000.0, 1.0), NO_VRATE);
}

// The known rate reaches the target through the store, row by row, and an unknown one stays
// unknown: three rows of one frame with a climb, a descent and a rate the tracker does not trust.
// REQ: OA-DSP-086
#[test]
fn the_rate_reaches_the_target_and_an_untrusted_rate_stays_unknown() {
    let mut o = output_new(4);
    for (addr, rate, var) in [(1, 1_800.0, 1.0), (2, -2_400.0, 4.0), (3, 900.0, 100.0)] {
        push(
            &mut o,
            T0,
            addr,
            ORD,
            (0.0, 0.0),
            10_000.0,
            COV,
            O_HAS_ALT | O_TICK,
        );
        let last = o.vrate_fpm.len() - 1;
        o.vrate_fpm[last] = rate;
        o.vrate_var_fps2[last] = var;
    }
    let store = store_of(&o);
    let mut set = targets_new(4).unwrap();
    targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    // Variance 100 (ft/s)^2 is a 10 ft/s deviation, above the 5 ft/s bound.
    assert_eq!(targets_columns(&set).vrate_fpm, &[1_800, -2_400, NO_VRATE]);
}

// The altitude the store keeps is rounded down to the foot, toward lower altitude, so the 4 999.6
// ft the tracker measured is 4 999 (rounding to nearest would give 5 000, a hundred above what
// was measured once the block shows hundreds), and -0.5 ft is -1.
// REQ: OA-DSP-087
#[test]
fn the_stored_altitude_is_rounded_down_not_to_nearest() {
    let mut o = output_new(4);
    for (addr, alt) in [(1, 4_999.6), (2, 35_000.4), (3, -0.5), (4, 5_000.0)] {
        push(
            &mut o,
            T0,
            addr,
            ORD,
            (0.0, 0.0),
            alt,
            COV,
            O_HAS_ALT | O_TICK,
        );
    }
    let store = store_of(&o);
    let mut set = targets_new(4).unwrap();
    targets_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        &proj(),
        &mut set,
    );
    assert_eq!(targets_columns(&set).alt_ft, &[4_999, 35_000, -1, 5_000]);
}

// The mark is at 30 s, whole seconds below 100 s, `99+` from 100 s; the age is the frame time
// minus the last measurement.
// REQ: OA-DSP-099
#[test]
fn the_measurement_age_mark_starts_at_thirty_seconds() {
    let ms = S / 1000;
    assert_eq!(aged_flags(Some(T0), 0), (0, 0));
    // 29.998 s, not 29.999 s: the lag is kept in whole ms rounded up so that the mark is never
    // late, and the mark may then appear up to 1 ms early; 29.998 s is clear of that margin.
    assert_eq!(aged_flags(Some(T0 - 29_998 * ms), 0), (0, 0));
    assert_eq!(aged_flags(Some(T0 - 30 * S), 0), (T_MEASUREMENT_OLD, 30));
    assert_eq!(
        aged_flags(Some(T0 - 99_900 * ms), 0),
        (T_MEASUREMENT_OLD, 99)
    );
    assert_eq!(aged_flags(Some(T0 - 100 * S), 0), (T_MEASUREMENT_OLD, 100));
    assert_eq!(
        aged_flags(Some(T0 - 100_000 * S), 0),
        (T_MEASUREMENT_OLD, MEAS_AGE_99_PLUS)
    );
}

// A missing, future or uncomputable measurement time is an unknown age, never fresh and never
// `OLD nn`.
// REQ: OA-DSP-099
#[test]
fn an_unknown_measurement_age_is_marked_and_never_read_as_fresh() {
    let unknown = (T_MEASUREMENT_AGE_UNKNOWN, 0);
    assert_eq!(aged_flags(Some(0), 0), unknown, "zero time");
    assert_eq!(aged_flags(None, 0), unknown, "no column");
    assert_eq!(aged_flags(Some(T0 + 1), 0), unknown, "later than the frame");
    assert_eq!(aged_flags(Some(i64::MIN), 0), unknown, "overflow");
    // A lag the row's 32-bit millisecond field cannot hold (about 49.7 days) is unknown too.
    assert_eq!(aged_flags(Some(-S), 0), unknown, "lag beyond the field");
    assert_eq!(aged_flags(Some(1), 0), unknown, "lag beyond the field");
    assert_eq!(
        aged_flags(Some(T0 - 100_000 * S), 0),
        (T_MEASUREMENT_OLD, MEAS_AGE_99_PLUS)
    );
}

// The row keeps the lag in whole milliseconds, rounded up, so the mark is never late: it may
// appear up to 1 ms early.
// REQ: OA-DSP-099
#[test]
fn rounding_the_lag_up_never_makes_the_thirty_second_mark_late() {
    let ms = S / 1000;
    assert_eq!(meas_lag_of(T0, T0 - 30 * S), 30_000);
    assert_eq!(meas_lag_of(T0, T0 - 29_999_500_000), 30_000);
    assert_eq!(aged_flags(Some(T0 - 30 * S), 0), (T_MEASUREMENT_OLD, 30));
    assert_eq!(aged_flags(Some(T0 - 29_998 * ms), 0), (0, 0));
    // A frame later than the row: true age 30.0005 s marks, and so does exactly 30.000 s (a lag
    // rounded down would have read 29.9995 s there).
    let (store, at) = (aged_store(Some(T0 - 29_999_500_000), 0), T0 + S / 1000);
    assert_eq!(marked_at(&store, at), (T_MEASUREMENT_OLD, 30));
    assert_eq!(marked_at(&store, T0 + 500_000), (T_MEASUREMENT_OLD, 30));
    assert_eq!(
        aged_flags(Some(T0 - 30_000_999_999), 0),
        (T_MEASUREMENT_OLD, 30)
    );
    // Sentinel cases of the lag itself.
    assert_eq!(meas_lag_of(T0, 0), MEAS_LAG_UNKNOWN);
    assert_eq!(meas_lag_of(T0, T0 + 1), MEAS_LAG_UNKNOWN);
    assert_eq!(meas_lag_of(i64::MAX, i64::MIN), MEAS_LAG_UNKNOWN);
    let max_ms = i64::from(u32::MAX) - 1;
    assert_eq!(meas_lag_of(T0, T0 - max_ms * 1_000_000), u32::MAX - 1);
    assert_eq!(
        meas_lag_of(T0, T0 - (max_ms + 1) * 1_000_000),
        MEAS_LAG_UNKNOWN
    );
}

// The age is the row's age at the frame plus the lag behind the row.
// REQ: OA-DSP-099
#[test]
fn the_age_at_a_later_frame_adds_the_frames_distance_from_the_row() {
    let store = aged_store(Some(T0 - 28 * S), 0);
    let mut set = targets_new(2).unwrap();
    // Ended rows are not shown (stale 3 s), so widen the stale window to ask 2 s later.
    let cfg = ConvertConfig {
        stale_ns: 10 * S,
        ..DEFAULT_CONVERT
    };
    targets_at(
        &store,
        &Callsigns::default(),
        T0 + S,
        &cfg,
        &proj(),
        &mut set,
    );
    assert_eq!(targets_columns(&set).flags[0], 0, "29 s");
    targets_clear(&mut set);
    targets_at(
        &store,
        &Callsigns::default(),
        T0 + 2 * S,
        &cfg,
        &proj(),
        &mut set,
    );
    assert_eq!(targets_columns(&set).flags[0], T_MEASUREMENT_OLD, "30 s");
    assert_eq!(targets_columns(&set).meas_age_s[0], 30);
}

// A track can be coasting and old at once; neither bit hides the other.
// REQ: OA-DSP-099
#[test]
fn a_coasting_track_can_also_be_old() {
    assert_eq!(
        aged_flags(Some(T0 - 45 * S), O_COAST),
        (T_COAST | T_MEASUREMENT_OLD, 45)
    );
}

// A sparse 10 s source never shows the mark while it updates; 30 s of silence shows `OLD 30`. The
// boundary does not depend on the tracker's coast window.
// REQ: OA-DSP-099
#[test]
fn a_ten_second_source_is_not_old_until_thirty_seconds_of_silence() {
    for since_update_s in 0..30 {
        assert_eq!(
            aged_flags(Some(T0 - since_update_s * S), 0).0 & T_MEASUREMENT_OLD,
            0
        );
    }
    assert_eq!(aged_flags(Some(T0 - 30 * S), 0), (T_MEASUREMENT_OLD, 30));
}

// A measurement column of the wrong length is refused before any row is read.
// REQ: OA-DSP-099
#[test]
fn a_short_measurement_column_is_a_length_error() {
    let c = cols(2);
    let mut s = RowStore::default();
    let m = [T0];
    let mut v = view(&c);
    v.meas_ns = Some(&m);
    let e = store_add(&mut s, &v, i64::MIN).unwrap_err();
    assert_eq!(
        e,
        RowsError::ColumnLength {
            column: "meas_ns",
            got: 1,
            want: 2
        }
    );
}

// The trail step and stale time are refused below zero, accepted at zero; the old-measurement time
// is refused below the 30 s boundary the display needs, accepted at it.
// REQ: OA-DSP-099
#[test]
fn a_negative_time_or_an_old_time_below_the_boundary_is_refused() {
    let with = |trail: i64, stale: i64, old: i64| {
        convert_check(&ConvertConfig {
            trail_step_ns: trail,
            stale_ns: stale,
            meas_old_ns: old,
            ..DEFAULT_CONVERT
        })
    };
    let old = 30 * S;
    assert!(with(0, 0, old).is_ok());
    assert!(with(1, 1, old + 1).is_ok());
    assert!(with(i64::MAX, i64::MAX, i64::MAX).is_ok());
    for (name, bad) in [
        ("trail", with(-1, 0, old)),
        ("stale", with(0, -1, old)),
        ("both", with(-1, -1, old)),
        ("old", with(0, 0, old - 1)),
        ("zero", with(0, 0, 0)),
        ("negative", with(0, 0, -1)),
        ("min", with(0, 0, i64::MIN)),
    ] {
        assert!(bad.is_err(), "{name}");
    }
    assert!(with(5, -1, old).is_err());
    assert!(with(-1, 5, old).is_err());
    // The trail length keeps its own bound: at the maximum is fine, one more is not.
    let trail = |n: usize| {
        convert_check(&ConvertConfig {
            trail_n: u8::try_from(n).unwrap(),
            ..DEFAULT_CONVERT
        })
    };
    assert!(trail(oa_display::traffic::MAX_TRAIL - 1).is_ok());
    assert!(trail(oa_display::traffic::MAX_TRAIL).is_ok());
    assert!(trail(oa_display::traffic::MAX_TRAIL + 1).is_err());
}

// A coasting track is listed with the whole seconds since its newest measurement; a track that is
// not coasting, or whose row has ended, is not; an unknown measurement time is listed as unknown.
// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn the_coast_list_has_the_coasting_tracks_with_the_age_of_their_measurement() {
    let list = |store: &RowStore, t_ns: i64| {
        let mut out = Vec::with_capacity(8);
        let omitted = coast_entries_at(
            store,
            &Callsigns::default(),
            t_ns,
            &DEFAULT_CONVERT,
            8,
            &mut out,
        );
        assert_eq!(omitted, 0);
        out.iter().map(|e| (e.addr, e.age_s)).collect::<Vec<_>>()
    };
    let coasting = aged_store(Some(T0 - 12 * S), O_COAST | O_TICK);
    assert_eq!(list(&coasting, T0), [(1, Some(12))]);
    // Two seconds later the same measurement is two seconds older.
    assert_eq!(list(&coasting, T0 + 2 * S), [(1, Some(14))]);
    // Past the stale time the track has ended and is no longer listed.
    assert!(list(&coasting, T0 + 4 * S).is_empty());
    // Not coasting: not listed.
    assert!(list(&aged_store(Some(T0), O_TICK), T0).is_empty());
    // No measurement time: listed, the age unknown.
    assert_eq!(list(&aged_store(None, O_COAST | O_TICK), T0), [(1, None)]);
}

// The status area and the coast list are on every replay frame at their fixed places: the time of
// the frame as HHMM SS, the range, an unknown altimeter and an open filter, a surveillance state
// that is unknown without health data, every drawn track counted as unowned, and the coasting
// tracks listed.
// REQ: OA-DSP-025, OA-DSP-109
#[test]
fn a_replay_frame_has_the_status_area_and_the_coast_list() {
    let store = synthetic_store();
    let mut r = replay_new(model(), &frame_cfg()).unwrap();
    // 20 s in: track 2 has been coasting for 5 s; all three are shown.
    let t = T0 + 20 * S;
    let info = replay_build(&mut r, &store, &Callsigns::default(), t, "STAMP").unwrap();
    let texts: Vec<String> = (0..r.list.texts.x.len())
        .map(|i| {
            let (s, n) = (r.list.texts.start[i] as usize, r.list.texts.len[i] as usize);
            r.list.text[s..s + n].to_string()
        })
        .collect();
    let day = (t / S).rem_euclid(86_400);
    let time = format!("{:04} {:02}", day / 3600 * 100 + day / 60 % 60, day % 60);
    for want in [
        time.as_str(),
        "RNG 30 NM",
        "ALTIM --.--",
        "FILTER NONE",
        "SURV --",
        "UNOWNED 3",
        "COAST 1",
    ] {
        assert!(texts.iter().any(|t| t == want), "{want}: {texts:?}");
    }
    assert_eq!(info.traffic.ownership_unknown_tracks, 3);
    assert_eq!((info.coast.listed, info.coast.shown), (1, 1));
    // The coasting track is listed by its address (no callsign) and the age of its measurement.
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("000002") && t.ends_with("0:00")),
        "{texts:?}"
    );
}

// A list that is full does not grow (a frame allocates nothing): the tracks that did not fit are
// counted, and the entries that fit are the lowest addresses.
// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn a_full_coast_list_counts_what_did_not_fit_and_never_grows() {
    let mut o = output_new(4);
    for addr in 1..=3 {
        push(
            &mut o,
            T0,
            addr,
            ORD,
            (0.0, 0.0),
            f32::NAN,
            COV,
            O_COAST | O_TICK,
        );
    }
    let store = store_of(&o);
    let mut out = Vec::with_capacity(2);
    let cap = out.capacity();
    let omitted = coast_entries_at(
        &store,
        &Callsigns::default(),
        T0,
        &DEFAULT_CONVERT,
        2,
        &mut out,
    );
    assert_eq!(out.capacity(), cap, "no allocation");
    assert_eq!((out.len(), omitted), (2, 1));
    assert!(out.iter().map(|e| e.addr).eq(1..=2));
}

// Every count of a frame is added to the run's, once for each frame: two frames of distinct counts
// give twice each, and the most drawn is the larger.
// REQ: OA-DSP-046
#[test]
fn a_run_adds_up_every_count_of_every_frame() {
    let tf = oa_display::traffic::TrafficStats {
        drawn: 3,
        off_screen: 5,
        cs_conflict: 7,
        r95_unknown: 11,
        alt_display_clamped: 13,
        gs_display_clamped: 17,
        refused: 19,
        malformed: 23,
        inconsistent: 29,
        invalid_position: 31,
        unprojectable: 37,
        vector_lost: 41,
        circle_failed: 43,
        circle_radius_clamped: 47,
        trail_dropped: 53,
        text_clipped: 59,
        ..Default::default()
    };
    let cv = ConvertStats {
        ended: 61,
        off_map: 67,
        reacq_age_unrepresentable: 71,
        time_overflow: 73,
        invalid_position: 79,
        unprojectable: 83,
        trail_dropped: 89,
        columns_inconsistent: 97,
        ..Default::default()
    };
    let mut tot = cli::RunTotals::default();
    cli::totals_add(&mut tot, &tf, &cv, 1, true);
    let mut small = tf;
    small.drawn = 2;
    cli::totals_add(&mut tot, &small, &cv, 0, false);
    assert_eq!(
        tot,
        cli::RunTotals {
            most_drawn: 3,
            frames_with_refused: 1,
            ended: 122,
            off_map: 134,
            off_screen: 10,
            cs_conflict: 14,
            r95_unknown: 22,
            alt_display_clamped: 26,
            gs_display_clamped: 34,
            refused: 38,
            malformed: 46,
            inconsistent: 58,
            invalid_position: 62,
            unprojectable: 74,
            vector_lost: 82,
            circle_failed: 86,
            circle_radius_clamped: 94,
            trail_dropped: 106,
            text_clipped: 118,
            stamp_clipped: 1,
            convert_invalid_position: 158,
            convert_unprojectable: 166,
            convert_trail_dropped: 178,
            reacq_age_unrepresentable: 142,
            time_overflow: 146,
            columns_inconsistent: 194,
        }
    );
}

// The status area's surveillance state is that of the safety layer: unknown with none, failed when
// the picture is frozen, degraded when anything is on the banner, normal otherwise; its time is the
// time of the day of the frame, its range whole, and its unowned count that of the frame.
// REQ: OA-DSP-025, OA-DSP-109
#[test]
fn the_status_area_reads_the_safety_layer_the_clock_and_the_ownership_count() {
    use oa_display::safety::SafetyStats;
    use oa_display::status_area::SurveillanceState as S_;
    use oa_scope_replay::frame::status_inputs;
    let tf = oa_display::traffic::TrafficStats {
        ownership_unknown_tracks: 4,
        ..Default::default()
    };
    let state = |s: Option<&SafetyStats>| status_inputs(30.0, T0, s, &tf).surveillance;
    assert_eq!(state(None), S_::Unknown);
    let calm = SafetyStats::default();
    assert_eq!(state(Some(&calm)), S_::Normal);
    let banner = SafetyStats {
        banner_lines: 1,
        ..calm
    };
    assert_eq!(state(Some(&banner)), S_::Degraded);
    let frozen = SafetyStats {
        frozen: true,
        ..calm
    };
    assert_eq!(state(Some(&frozen)), S_::Failed);
    // Frozen outranks a banner.
    let both = SafetyStats {
        frozen: true,
        banner_lines: 3,
        ..calm
    };
    assert_eq!(state(Some(&both)), S_::Failed);
    let i = status_inputs(29.6, 0, None, &tf);
    assert_eq!(i.utc_seconds_of_day, Some(0));
    assert_eq!(i.range_nm, 30);
    assert_eq!(i.unowned_tracks, 4);
    assert_eq!(
        (i.altimeter_hundredths, i.filter_low_hundreds),
        (None, None)
    );
    // 86 399 s into the day, and a time before 1970 reads as the time of its own day.
    assert_eq!(
        status_inputs(1.0, 86_399 * S, None, &tf).utc_seconds_of_day,
        Some(86_399)
    );
    assert_eq!(
        status_inputs(1.0, 86_400 * S, None, &tf).utc_seconds_of_day,
        Some(0)
    );
    assert_eq!(
        status_inputs(1.0, -S, None, &tf).utc_seconds_of_day,
        Some(86_399)
    );
}

// A track is still listed when its newest row is exactly the stale time old, and not a nanosecond
// after.
// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn a_coasting_track_is_listed_up_to_and_including_the_stale_time() {
    let coasting = aged_store(Some(T0), O_COAST | O_TICK);
    let list = |t_ns: i64| {
        let mut out = Vec::with_capacity(4);
        coast_entries_at(
            &coasting,
            &Callsigns::default(),
            t_ns,
            &DEFAULT_CONVERT,
            4,
            &mut out,
        );
        out.len()
    };
    assert_eq!(list(T0 + DEFAULT_CONVERT.stale_ns), 1);
    assert_eq!(list(T0 + DEFAULT_CONVERT.stale_ns + 1), 0);
}

// REQ: OA-DSP-099
#[test]
fn a_clip_run_ages_a_track_from_its_last_applied_report_not_from_a_refused_one() {
    let dir = tmp("meas_time_clip");
    // One parked aircraft reporting once a second for ten seconds, then three reports 111 km
    // north that the tracker refuses (fewer than the five that make it start again).
    let mut bytes = Vec::new();
    for k in 0..13i64 {
        let mut row: Row = ROW_EMPTY;
        row.time_ns = T0 + k * S;
        row.icao = 0xA00001;
        row.lat_e7 = ORD.0 + if k < 10 { 0 } else { 1_000_000 };
        row.lon_e7 = ORD.1;
        row.nic = 8;
        row.nac_p = 10;
        row.sil = 3;
        row.version = 2;
        let mut r = Reports::default();
        reports_push(&mut r, &row);
        let mut payload = Vec::new();
        encode_payload(&mut payload, &r, 0, 1).unwrap();
        let mut buf = vec![0u8; oa_feed::MAX_FRAME_LEN];
        let n = oa_feed::encode_frame(
            &mut buf,
            1,
            oa_feed::FLAG_BYTES,
            k as u64,
            T0 + k * S,
            (T0 + k * S) / 1_000_000,
            &payload,
        )
        .unwrap();
        bytes.extend_from_slice(&buf[..n]);
    }
    let clip = dir.join("clip.oaf");
    std::fs::write(&clip, bytes).unwrap();
    let (store, _, tr) = cli::track_window(&clip, T0 - S, T0 + 20 * S, T0 + 60 * S, 0).unwrap();
    assert_eq!(tr.jump_rejected, 3);
    // The last report applied was at second 9; the refused ones at 10 to 12 do not count.
    let age_marks = T_MEASUREMENT_OLD | T_MEASUREMENT_AGE_UNKNOWN;
    let under = marked_at(&store, T0 + 9 * S + 30 * S - 1_000_000);
    assert_eq!((under.0 & age_marks, under.1), (0, 0));
    let over = marked_at(&store, T0 + 42 * S);
    assert_eq!((over.0 & age_marks, over.1), (T_MEASUREMENT_OLD, 33));
}

// REQ: OA-DIF-006
#[test]
fn the_targets_before_a_map_are_the_ones_a_map_then_places() {
    let mut o = output_new(8);
    push(
        &mut o,
        T0,
        7,
        ORD,
        (100.0, 0.0),
        35_000.0,
        COV,
        O_HAS_ALT | O_TICK,
    );
    // Two degrees north: a valid position, well off a 30 NM map.
    push(
        &mut o,
        T0,
        8,
        (ORD.0 + 20_000_000, ORD.1),
        (0.0, 0.0),
        1000.0,
        COV,
        O_HAS_ALT,
    );
    push(
        &mut o,
        T0,
        9,
        (ORD.0 + 1_000_000, ORD.1),
        (0.0, 0.0),
        2000.0,
        COV,
        O_COAST,
    );
    // A track that ended an hour ago, and a row that is not a position on the globe.
    push(&mut o, T0 - 3600 * S, 10, ORD, (0.0, 0.0), 1000.0, COV, 0);
    push(&mut o, T0, 11, (950_000_000, 0), (0.0, 0.0), 1000.0, COV, 0);
    let store = store_of(&o);
    let calls = Callsigns::default();

    let mut unplaced = Vec::new();
    let st = targets_unplaced_at(&store, &calls, T0, &DEFAULT_CONVERT, &mut unplaced);
    // Every valid, current position is offered, in address order, off the map or not.
    assert_eq!(
        unplaced.iter().map(|t| t.addr).collect::<Vec<_>>(),
        [7, 8, 9]
    );
    assert_eq!(
        (st.ended, st.invalid_position, st.columns_inconsistent),
        (1, 1, 0)
    );
    assert_eq!((st.added, st.off_map), (0, 0), "placing is the display's");

    // Placing them on a map gives the set the one-step conversion gives, and the same counts.
    let mut whole = targets_new(8).unwrap();
    let all = targets_at(&store, &calls, T0, &DEFAULT_CONVERT, &proj(), &mut whole);
    let mut placed = targets_new(8).unwrap();
    let stats = oa_display::place::targets_place(&mut placed, &proj(), &unplaced);
    assert_eq!(placed, whole);
    assert_eq!((stats.added, stats.off_map), (all.added, all.off_map));
    assert_eq!(
        (st.ended, st.invalid_position),
        (all.ended, all.invalid_position)
    );
    assert_eq!(targets_columns(&placed).addr, [7, 9]);
    assert_eq!(all.off_map, 1);
}

// REQ: OA-DIF-006
#[test]
fn a_published_frame_is_drawn_as_the_frame_the_tables_draw() {
    use oa_display::safety::{
        status_lines, BannerInputs, BannerKind, FeedState, FeedStatus, PictureLine,
        PictureLineKind, ProbeBanner,
    };
    use oa_safety::inhibit::inhibits_new;
    use oa_safety::net::{state_report, state_table_new, NetReport, NETS};
    use oa_scope_replay::frame::PictureInputs;
    use oa_scope_replay::frame::{replay_build_prepared, replay_build_published, replay_prepare};

    let mut states = state_table_new(30 * S, S).unwrap();
    for net in NETS {
        state_report(&mut states, net, NetReport::Running, T0, T0).unwrap();
    }
    let inhibits = inhibits_new();
    let feeds = [FeedStatus {
        name: *b"ADSB\0\0\0\0",
        state: FeedState::Lost { age_ms: 12_000 },
    }];
    let inset = oa_display::status_strip::regional_status_plan()
        .unwrap()
        .top_inset_px();
    let at = T0 + 10 * S;
    let store = synthetic_store();
    let calls = Callsigns::default();

    // The frame the tables draw.
    let mut tables = replay_new_with_top_inset(model(), &frame_cfg(), inset).unwrap();
    let convert = replay_prepare(&mut tables, &store, &calls, at);
    let info_tables = replay_build_prepared(
        &mut tables,
        &convert,
        at,
        "STAMP",
        Some(&ReplaySafety {
            states: &states,
            inhibits: &inhibits,
            feeds: &feeds,
            newest_track_ns: Some(at),
            frozen_limit_ns: 5 * S,
            use_reserved_status_header: true,
            traffic_block_policies: None,
            probe: ProbeBanner::default(),
            ca_inhibited: &[],
            ca_r95_clamped: &[],
        }),
        None,
        None,
    )
    .unwrap();
    replay_raster(&mut tables).unwrap();

    // The frame drawn from what the engine would publish: the targets before a map, the coast list
    // and the banner lines.
    let mut published = replay_new_with_top_inset(model(), &frame_cfg(), inset).unwrap();
    let mut unplaced = Vec::new();
    let engine = targets_unplaced_at(&store, &calls, at, &DEFAULT_CONVERT, &mut unplaced);
    published.coast_omitted = coast_entries_at(
        &store,
        &calls,
        at,
        &DEFAULT_CONVERT,
        frame_cfg().max_targets,
        &mut published.coast,
    );
    targets_clear(&mut published.set);
    let placed =
        oa_display::place::targets_place(&mut published.set, &published.view.proj, &unplaced);
    let status = status_lines(
        &BannerInputs {
            states: &states,
            inhibits: &inhibits,
            now_ns: at,
            feeds: &feeds,
            newest_track_ns: Some(at),
            frozen_limit_ns: 5 * S,
            probe: ProbeBanner::default(),
        },
        true,
        0,
        0,
    );
    let mut lines = Vec::new();
    for n in 0..status.len() {
        let (text, kind) = status.line(n).unwrap();
        if let BannerKind::Feed(_) = kind {
            lines.push(PictureLine {
                text,
                kind: PictureLineKind::Feed,
            });
        }
    }
    assert_eq!(lines.len(), 1, "the lost feed is the one line");
    let stats = oa_scope_replay::rows::ConvertStats {
        added: placed.added,
        off_map: placed.off_map,
        ..Default::default()
    };
    let info_published = replay_build_published(
        &mut published,
        &stats,
        at,
        "STAMP",
        &PictureInputs {
            lines: &lines,
            not_provided: None,
            inhibits: &[],
            policy: None,
            ownership: None,
        },
        None,
    )
    .unwrap();
    replay_raster(&mut published).unwrap();

    assert_eq!(
        (engine.ended, engine.invalid_position),
        (convert.ended, convert.invalid_position)
    );
    assert_eq!(info_published.traffic, info_tables.traffic);
    assert_eq!(info_published.safety_stats, info_tables.safety_stats);
    assert_eq!(info_published.coast, info_tables.coast);
    assert_eq!(published.list.text, tables.list.text);
    assert_eq!(
        frame_digest(&published.spec, &published.buf).unwrap(),
        frame_digest(&tables.spec, &tables.buf).unwrap()
    );
}
