//! Seventh-train mutant closers: the block policy and notice size reach a frame built from the
//! prepared targets, with and without caller marks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::model::{empty_model, Meta};
use oa_display::safety::{FeedState, FeedStatus};
use oa_display::traffic::{
    BlockMarks, TrafficBlockDetail, TrafficBlockPolicy, TrafficGround, DEFAULT_STYLE,
};
use oa_safety::inhibit::inhibits_new;
use oa_safety::net::{state_report, state_table_new, NetReport, NETS};
use oa_scope_replay::adapt::{row_columns, ColumnBuf};
use oa_scope_replay::frame::{
    replay_build_prepared, replay_new, replay_prepare, Replay, ReplayConfig, ReplaySafety,
};
use oa_scope_replay::rows::{Callsigns, RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{store_add, store_finish};
use oa_track::{output_new, TrackOutput, O_HAS_ALT, O_TICK};

const S: i64 = 1_000_000_000;
const T0: i64 = 1_794_772_800 * S;
const ADDR: u32 = 0xA00001;

fn output() -> TrackOutput {
    let mut out = output_new(4);
    for k in 0..2u32 {
        out.t_ns.push(T0);
        out.addr.push(ADDR + k);
        out.ident.push(u16::MAX);
        out.ident_ns.push(i64::MIN);
        out.ident_conflict.push(0);
        out.lat_e7.push(419_786_000 + 1_000 * k as i32);
        out.lon_e7.push(-879_048_000);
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
            range_nm: 30.0,
            width: 800,
            height: 360,
            // One target fits; the other is refused and the frame says so in a notice.
            max_targets: 1,
            style: DEFAULT_STYLE,
            convert: DEFAULT_CONVERT,
        },
    )
    .unwrap()
}

/// What a frame drew: altitude-only blocks, and the size of the "TARGETS NOT DRAWN" notice.
fn frame(marks: Option<&BlockMarks<'_>>, policies: Option<&[TrafficBlockPolicy]>) -> (u32, u8) {
    let mut r = replay();
    r.sizes.traffic_notice = 17;
    let mut states = state_table_new(10 * S, 5 * S).unwrap();
    for net in NETS {
        state_report(&mut states, net, NetReport::Running, T0, T0).unwrap();
    }
    let inhibits = inhibits_new();
    let feeds = [FeedStatus {
        name: *b"ADSB\0\0\0\0",
        state: FeedState::Lost { age_ms: 2_000 },
    }];
    let safety = ReplaySafety {
        states: &states,
        inhibits: &inhibits,
        feeds: &feeds,
        newest_track_ns: Some(T0),
        frozen_limit_ns: S,
        use_reserved_status_header: false,
        traffic_block_policies: policies,
        probe: oa_display::core::safety::ProbeBanner::default(),
        ca_inhibited: &[],
        ca_r95_clamped: &[],
    };
    let mut store = RowStore::default();
    store_add(
        &mut store,
        &row_columns(&output(), &mut ColumnBuf::default()),
        i64::MIN,
    )
    .unwrap();
    assert_eq!(store_finish(&mut store), 0);
    let t = T0 + S;
    let convert = replay_prepare(&mut r, &store, &Callsigns::default(), t);
    let info =
        replay_build_prepared(&mut r, &convert, t, "T+1S", Some(&safety), None, marks).unwrap();
    assert_eq!(info.traffic.drawn, 1);
    let at = (0..r.list.texts.x.len())
        .find(|&i| {
            let s = usize::try_from(r.list.texts.start[i]).unwrap();
            let n = usize::try_from(r.list.texts.len[i]).unwrap();
            r.list.text[s..s + n].starts_with("TARGETS NOT DRAWN")
        })
        .expect("the refused target is announced");
    (info.traffic.altitude_only_blocks, r.list.texts.size[at])
}

// REQ: OA-DSP-040
#[test]
fn policy_and_notice_size_reach_the_frame_whether_or_not_marks_are_given() {
    let policy = [TrafficBlockPolicy {
        address: ADDR,
        detail: TrafficBlockDetail::AltitudeOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }];
    let marks = BlockMarks::default();
    // No marks: the safety layer's policy and the profile's notice size apply.
    assert_eq!(frame(None, Some(&policy)), (1, 17));
    assert_eq!(frame(None, None), (0, 17));
    // Marks that leave both unset: the same.
    assert_eq!(frame(Some(&marks), Some(&policy)), (1, 17));
    assert_eq!(frame(Some(&marks), None), (0, 17));
}
