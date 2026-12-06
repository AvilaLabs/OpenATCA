//! The screen positions `replay_prepare` keeps for the rest of the frame: they are the projection
//! of each target, current for the view they were made with, and a view that changes before the
//! frame is built sends the build back to projecting, with the same frame as projecting first.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::model::{empty_model, Meta};
use oa_display::list::DisplayList;
use oa_display::safety::{FeedState, FeedStatus};
use oa_display::scene::LEGEND_STRIP_PX;
use oa_display::traffic::{map_position, targets_columns, targets_screen, MapPos, DEFAULT_STYLE};
use oa_safety::inhibit::inhibits_new;
use oa_safety::net::{state_report, state_table_new, NetReport, NETS};
use oa_scope_replay::adapt::{row_columns, ColumnBuf};
use oa_scope_replay::frame::{
    replay_build_prepared, replay_new, replay_prepare, replay_set_position, Replay, ReplayConfig,
    ReplaySafety,
};
use oa_scope_replay::rows::{Callsigns, RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{store_add, store_finish};
use oa_track::{output_new, TrackOutput, O_HAS_ALT, O_TICK};

const S: i64 = 1_000_000_000;
const T0: i64 = 1_794_772_800 * S;
const ADDR: u32 = 0xA00001;

fn output() -> TrackOutput {
    let mut out = output_new(8);
    // Four targets: three on the map and one far off it.
    for (k, (lat, lon)) in [
        (419_786_000, -879_048_000),
        (420_786_000, -878_048_000),
        (418_786_000, -880_048_000),
        (200_000_000, -100_000_000),
    ]
    .into_iter()
    .enumerate()
    {
        out.t_ns.push(T0);
        out.addr.push(ADDR + u32::try_from(k).unwrap());
        out.ident.push(u16::MAX);
        out.ident_ns.push(i64::MIN);
        out.ident_conflict.push(0);
        out.lat_e7.push(lat);
        out.lon_e7.push(lon);
        out.vel_east_mps.push(40.0);
        out.vel_north_mps.push(0.0);
        out.pos_cov_m2.push([100.0, 0.0, 100.0]);
        out.vel_cov_m2s2.push([1.0, 0.0, 1.0]);
        out.turn_rate_rps.push(0.0);
        out.alt_ft.push(12_000.0);
        out.alt_var_ft2.push(100.0);
        out.vrate_fpm.push(0.0);
        out.vrate_var_fps2.push(1.0);
        out.mu_h.push([1.0, 0.0]);
        out.mu_v.push([1.0, 0.0]);
        out.flags.push(O_HAS_ALT | O_TICK);
    }
    out
}

fn replay() -> Replay {
    let model = empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [1; 32],
        cifp_sha256: [2; 32],
    });
    replay_new(
        model,
        &ReplayConfig {
            centre_lat_e7: 419_786_000,
            centre_lon_e7: -879_048_000,
            range_nm: 60.0,
            width: 800,
            height: 600,
            max_targets: 8,
            style: DEFAULT_STYLE,
            convert: DEFAULT_CONVERT,
        },
    )
    .unwrap()
}

fn store() -> RowStore {
    let mut store = RowStore::default();
    store_add(
        &mut store,
        &row_columns(&output(), &mut ColumnBuf::default()),
        i64::MIN,
    )
    .unwrap();
    assert_eq!(store_finish(&mut store), 0);
    store
}

/// The frame of the four targets in the view with 30 rows more at the top: the view moved before
/// the targets are prepared, or after, between the prepare and the build.
fn frame(move_first: bool) -> DisplayList {
    let mut r = replay();
    let mut states = state_table_new(10 * S, 5 * S).unwrap();
    for net in NETS {
        state_report(&mut states, net, NetReport::Running, T0, T0).unwrap();
    }
    let inhibits = inhibits_new();
    let feeds = [FeedStatus {
        name: *b"ADSB\0\0\0\0",
        state: FeedState::Live,
    }];
    let safety = ReplaySafety {
        states: &states,
        inhibits: &inhibits,
        feeds: &feeds,
        newest_track_ns: Some(T0),
        frozen_limit_ns: S,
        use_reserved_status_header: false,
        traffic_block_policies: None,
        probe: oa_display::core::safety::ProbeBanner::default(),
        ca_inhibited: &[],
        ca_r95_clamped: &[],
    };
    let t = T0 + S;
    let store = store();
    let (sizes, style) = (r.sizes, DEFAULT_STYLE);
    let convert = if move_first {
        replay_set_position(&mut r, sizes, style, LEGEND_STRIP_PX + 30).unwrap();
        replay_prepare(&mut r, &store, &Callsigns::default(), t)
    } else {
        let convert = replay_prepare(&mut r, &store, &Callsigns::default(), t);
        // The positions are for the view as it was; the view changes before the frame is built.
        assert!(targets_screen(&r.set, &r.view.proj).is_some());
        replay_set_position(&mut r, sizes, style, LEGEND_STRIP_PX + 30).unwrap();
        assert!(targets_screen(&r.set, &r.view.proj).is_none());
        convert
    };
    replay_build_prepared(&mut r, &convert, t, "T+1S", Some(&safety), None, None).unwrap();
    r.list
}

// The prepared targets carry their place on the screen for the view they were prepared in: the
// three on the map hold what `map_position` gives, and the one off the map was not offered.
// REQ: OA-DSP-040
#[test]
fn prepared_targets_hold_the_place_on_the_screen_that_projecting_gives() {
    let mut r = replay();
    let convert = replay_prepare(&mut r, &store(), &Callsigns::default(), T0 + S);
    assert_eq!(convert.added, 3);
    assert_eq!(convert.off_map, 1);
    let (xs, ys) = targets_screen(&r.set, &r.view.proj).expect("the set is sealed for the view");
    let cols = targets_columns(&r.set);
    assert_eq!(xs.len(), 3);
    for (k, (&la, &lo)) in cols.lat_e7.iter().zip(cols.lon_e7).enumerate() {
        let MapPos::On(point) = map_position(&r.view.proj, la, lo) else {
            panic!("a prepared target is on the map");
        };
        assert_eq!((xs[k], ys[k]), point);
    }
}

// A view that changes between the prepare and the build gives the frame that preparing in that view
// gives: the stored positions are for the old view and are not used.
// REQ: OA-DSP-040
#[test]
fn a_view_changed_between_prepare_and_build_gives_the_frame_of_that_view() {
    let moved_first = frame(true);
    let moved_between = frame(false);
    assert!(moved_first == moved_between);
    // The view did move: the original view's frame is another one.
    let mut r = replay();
    let before = r.view.proj;
    let (sizes, style) = (r.sizes, DEFAULT_STYLE);
    replay_set_position(&mut r, sizes, style, LEGEND_STRIP_PX + 30).unwrap();
    assert!(before != r.view.proj);
}
