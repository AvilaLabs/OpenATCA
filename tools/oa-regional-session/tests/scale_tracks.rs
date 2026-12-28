//! Scale checks on the real regional runtime (CAP gate J1c): every simulated aircraft is tracked
//! and nothing is dropped silently. The regular tests run at reduced scale; the full 10,000 are
//! `#[ignore]`d and run by `regional-scale-load`, which also measures them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::interaction::{
    interaction_new, FlightIdentity, Intent, TargetView, MAX_TARGET_VIEWS,
};
use oa_regional_session::commands::{current_views, dispatch, ControllerFrame};
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::flight::{flight_driver_new, FlightDriverConfig};
use oa_regional_session::input::OperatorCommand;
use oa_regional_session::parse_event_line;
use oa_regional_session::runtime::{
    FlightEvidence, RegionalRunProfile, VerticalNote, NO_VERTICAL_PROFILE,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_run::{gap_probe, measured, run, spread, RunConfig, RunResult};
use oa_regional_session::surveillance::{
    candidate_capacity, frame_drain_rows, gap_drain_rows, open_alert_capacity,
    required_candidate_capacity, ObservedTrack, SurveillanceConfig, CANDIDATE_TABLE_CEILING,
    MAX_OFFLINE_CANDIDATE_PAIRS, MAX_OFFLINE_DRAIN_ROWS, MAX_OFFLINE_TRACKS, OPEN_ALERTS_PER_TRACK,
    SCALE_OPEN_ALERTS,
};

// The capacities the gate needs, checked when this file compiles.
const _: () = assert!(MAX_OFFLINE_TRACKS >= 10_000);
// A 60 s gap of every track plus one cutoff's update rows.
const _: () = assert!(MAX_OFFLINE_DRAIN_ROWS >= MAX_OFFLINE_TRACKS * 60 + 8_192);

// A controller view for every track of the largest profile.
const _: () = assert!(MAX_TARGET_VIEWS >= MAX_OFFLINE_TRACKS);

fn config(variant: LoadVariant, aircraft: usize, seconds: u32) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 20_261_201,
            aircraft,
            variant,
        },
        seconds,
        warmup_s: 12,
        render: false,
        msaw: false,
        ca_reference: false,
    }
}

fn losses(result: &RunResult) -> u64 {
    let pick: [fn(&oa_regional_session::scale_run::Counters) -> u64; 12] = [
        |c| c.tracker_capacity_refused,
        |c| c.tracker_numerical_refused,
        |c| c.tracker_rows_unrepresentable,
        |c| c.tracker_nan_covariance,
        |c| c.tracker_late_window,
        |c| c.ca_rows_over_capacity,
        |c| c.ca_tracks_unscanned,
        |c| c.ca_candidates_dropped,
        |c| c.ca_not_evaluated,
        |c| c.ca_work_short,
        |c| c.ca_input_short,
        |c| c.tracks_not_shown + c.live_without_row + c.baro_table_full + c.measurement_rejections,
    ];
    pick.iter()
        .map(|p| spread(result, |f| p(&f.counters)).3)
        .sum()
}

// REQ: OA-REG-061
#[test]
fn the_scale_profile_is_the_largest_offline_envelope() {
    let profile = RegionalRunProfile::scale_tracks();
    assert_eq!(profile.surveillance.max_tracks, MAX_OFFLINE_TRACKS);
    assert_eq!(MAX_OFFLINE_CANDIDATE_PAIRS, 75_491_328);
    assert!(
        RegionalRunProfile::scale_tracks_rendered()
            .surveillance
            .render_scope
    );
}

// The big tables of the scale profile, each from the traffic it admits (derivations at the
// functions in `surveillance`), and each above the peak measured at 10,000 aircraft over CONUS in
// 600 s (seed 20261201): 15,907 candidate pairs, 351 open alerts, 14,100 output rows over CONUS,
// and 202,169 pairs and 7,186 open alerts in the dense variant. The open alerts are at least four
// times the densest peak, the candidate table ten times the 13,750 pairs of the 17 Nov whole-US
// hour (OA-CA-073), the output table fifty times the frame peak
// (it holds a 60 s gap, OA-REG-061, so it does not shrink with the peak). Every pair of 12,288
// tracks is 75,491,328, the work budget 1,572,864.
// Mutation killed: any constant or comparison in the four sizing functions.
// REQ: OA-REG-061
#[test]
fn the_scale_profile_tables_are_sized_from_the_traffic_it_admits() {
    let profile = RegionalRunProfile::scale_tracks().surveillance;
    assert_eq!(profile.max_ca_work_per_frame, 1_572_864);
    assert_eq!(profile.max_candidate_pairs, 140_000);
    assert_eq!(profile.max_open_alerts, 32_768);
    assert_eq!(profile.max_drain_rows, 20_480);
    // 10 times the 13,750 pairs a cycle of the 17 Nov whole-US hour peaked at; 6 times its grid work.
    assert!(profile.max_candidate_pairs >= 10 * 13_750);
    assert!(profile.max_ca_work_per_frame >= 6 * 260_420);
    assert!(profile.max_open_alerts >= 4 * 7_186);
    // One frame's rows: a tick of every track and a cutoff's updates, 10,000 + 8,192 at the least.
    assert!(profile.max_drain_rows >= frame_drain_rows(10_000));
    assert_eq!(profile.max_candidate_pairs, CANDIDATE_TABLE_CEILING);
    assert_eq!(profile.max_open_alerts, SCALE_OPEN_ALERTS);
    // A profile must hold the pairs one cycle can find, never more than the ceiling.
    assert_eq!(required_candidate_capacity(100, 4_950), 4_950);
    assert_eq!(required_candidate_capacity(100, 4_949), 4_949);
    assert_eq!(required_candidate_capacity(100, 9_999), 4_950);
    assert_eq!(
        required_candidate_capacity(MAX_OFFLINE_TRACKS, u64::MAX),
        CANDIDATE_TABLE_CEILING
    );
    assert_eq!(
        required_candidate_capacity(529, u64::MAX),
        candidate_capacity(529, u64::MAX)
    );
    // 530 tracks have 140,185 pairs, above the ceiling of 140,000.
    assert_eq!(
        required_candidate_capacity(530, u64::MAX),
        CANDIDATE_TABLE_CEILING
    );
    // The pairs one cycle can find: the smaller of all pairs and the work budget, on both sides.
    assert_eq!(candidate_capacity(100, 4_950), 4_950);
    assert_eq!(candidate_capacity(100, 4_949), 4_949);
    assert_eq!(candidate_capacity(100, 4_951), 4_950);
    assert_eq!(candidate_capacity(1, 5), 0);
    assert_eq!(candidate_capacity(0, 5), 0);
    assert_eq!(
        candidate_capacity(MAX_OFFLINE_TRACKS, u64::MAX),
        MAX_OFFLINE_CANDIDATE_PAIRS
    );
    // Sixteen open alerts a track, never more than every pair.
    assert_eq!(OPEN_ALERTS_PER_TRACK, 16);
    assert_eq!(open_alert_capacity(34), 544);
    assert_eq!(open_alert_capacity(33), 528);
    assert_eq!(open_alert_capacity(32), 496);
    assert_eq!(open_alert_capacity(40), 640);
    assert_eq!(open_alert_capacity(1), 0);
    // A 60 s gap of every track and a cutoff's update rows.
    assert_eq!(gap_drain_rows(10_000), 608_192);
    assert_eq!(gap_drain_rows(0), 8_192);
    assert_eq!(gap_drain_rows(MAX_OFFLINE_TRACKS), 745_472);
    // The scale profile's table holds one frame's rows, not a gap's.
    assert_eq!(frame_drain_rows(MAX_OFFLINE_TRACKS), 20_480);
    assert_eq!(frame_drain_rows(0), 8_192);
    assert_eq!(frame_drain_rows(10_000), 18_192);
    // The small profiles keep their own capacities.
    let small = oa_regional_session::surveillance::DEFAULT_SURVEILLANCE_PROFILE;
    assert_eq!(
        small.max_candidate_pairs,
        candidate_capacity(small.max_tracks, small.max_ca_work_per_frame)
    );
    assert_eq!(small.max_open_alerts, open_alert_capacity(small.max_tracks));
}

// REQ: OA-REG-061
#[test]
fn every_aircraft_of_a_reduced_conus_load_is_tracked_and_nothing_is_dropped() {
    let result = run(&config(LoadVariant::Conus, 1_000, 30), |_| {}).unwrap();
    assert_eq!(measured(&result).len(), 30);
    for sample in measured(&result) {
        assert_eq!(sample.tracks, 1_000, "second {}", sample.second);
        assert_eq!(sample.tentative, 0, "second {}", sample.second);
    }
    assert_eq!(losses(&result), 0);
    let (_, _, _, candidates) = spread(&result, |f| f.counters.ca_candidates);
    assert!(candidates > 0, "the terminal cluster produces pair work");
}

// REQ: OA-REG-061
#[test]
fn every_aircraft_of_a_reduced_dense_load_is_tracked_with_real_pair_work() {
    let result = run(&config(LoadVariant::Dense, 1_000, 20), |_| {}).unwrap();
    for sample in measured(&result) {
        assert_eq!(sample.tracks, 1_000, "second {}", sample.second);
    }
    assert_eq!(losses(&result), 0);
    let (_, _, _, open) = spread(&result, |f| f.counters.ca_open);
    assert!(open > 0, "a dense region opens conflict alerts");
}

// REQ: OA-REG-061
#[test]
fn the_same_seed_gives_the_same_frames_and_a_load_past_capacity_is_counted() {
    // Two runs of one seed agree on every deterministic count. Then a profile with room for 40
    // tracks takes 50 aircraft: 40 are tracked, and the other ten are counted as refused, not
    // dropped silently.
    let a = run(&config(LoadVariant::Conus, 300, 10), |_| {}).unwrap();
    let b = run(&config(LoadVariant::Conus, 300, 10), |_| {}).unwrap();
    let key = |r: &RunResult| {
        r.frames
            .iter()
            .map(|f| (f.tracks, f.events, f.counters))
            .collect::<Vec<_>>()
    };
    assert_eq!(key(&a), key(&b));
    let small =
        oa_regional_session::scale_run::run_with_capacity(&config(LoadVariant::Conus, 50, 10), 40)
            .unwrap();
    for sample in measured(&small) {
        assert_eq!(sample.tracks, 40, "second {}", sample.second);
    }
    let (_, _, _, refused) = spread(&small, |f| f.counters.tracker_capacity_refused);
    assert!(refused > 0, "the refused reports are counted");
    let (_, _, _, not_shown) = spread(&small, |f| f.counters.tracks_not_shown);
    assert!(
        not_shown > 0,
        "the session reports aircraft that may be missing"
    );
}

/// SHA-256 of every frame's track count, event count and capacity counters of a run, in debug
/// text (exact for every field); the timing fields of a sample are not in it, nor is the value of
/// the conflict-alert grid work counter, the one count the scan changed (it no longer pays for
/// cells with no aircraft). The counts of the look-ahead by later places are left out where all are zero, as
/// they are with one minimum everywhere.
fn counted_digest(result: &RunResult) -> String {
    let mut digest = oa_sha256::Sha256::new();
    for f in &result.frames {
        let mut text = format!(
            "{}|{}|{}|{}|{:?}\n",
            f.second, f.tracks, f.tentative, f.events, f.counters
        );
        while let Some(i) = text.find("grid_work: ") {
            let from = i + "grid_work: ".len();
            let to = from + text[from..].find(|c: char| !c.is_ascii_digit()).unwrap();
            text.replace_range(i..to, "gw: X");
        }
        let no_ahead =
            "ca_ahead_pairs: 0, ca_ahead_stepped: 0, ca_ahead_work: 0, ca_not_looked_ahead: 0, ";
        let text = text.replace(no_ahead, "");
        digest.update(text.as_bytes()).unwrap();
    }
    oa_sha256::to_hex(&digest.finalize())
}

// Recorded on origin/main c0fb688 and unchanged at c929299, before the candidate, alert, output and log tables were sized
// from the profile: the same loads on the scale profile give the same counts in every frame (the
// conflict-alert work and its open and closed alerts included in the dense load).
// REQ: OA-REG-061, OA-REG-064
#[test]
fn the_reduced_loads_give_the_counts_recorded_before_the_tables_were_sized() {
    let conus = run(&config(LoadVariant::Conus, 300, 20), |_| {}).unwrap();
    assert_eq!(
        counted_digest(&conus),
        "21634cda520cccacbaf0efeada07984dd4d9a0a79747e10cf2f04d547104f86d"
    );
    let dense = run(&config(LoadVariant::Dense, 300, 20), |_| {}).unwrap();
    assert_eq!(
        counted_digest(&dense),
        "5f16c897c9e7147e652b7ef34d09cf53969731f9751d9bfb7fb93de20a7f0453"
    );
}

// REQ: OA-REG-061
#[test]
fn msaw_runs_over_every_track_of_a_reduced_load() {
    let mut cfg = config(LoadVariant::Conus, 500, 10);
    cfg.msaw = true;
    let result = run(&cfg, |_| {}).unwrap();
    for sample in measured(&result) {
        assert_eq!(sample.tracks, 500);
    }
    assert_eq!(losses(&result), 0);
    assert_eq!(spread(&result, |f| f.counters.msaw_rows_over_capacity).3, 0);
    assert_eq!(spread(&result, |f| f.counters.msaw_open_table_refused).3, 0);
}

// REQ: OA-REG-061
#[test]
fn the_scope_is_drawn_with_every_track_of_a_small_load() {
    let mut cfg = config(LoadVariant::Conus, 200, 3);
    cfg.render = true;
    let result = run(&cfg, |_| {}).unwrap();
    for sample in measured(&result) {
        assert_eq!(sample.tracks, 200);
        assert_eq!(
            sample.displayed + sample.counters.display_off_screen as u32,
            200
        );
    }
    assert_eq!(spread(&result, |f| f.counters.display_refused).3, 0);
}

// REQ: OA-REG-061
#[test]
#[ignore = "full scale: about three minutes in the test profile; `regional-scale-load` measures the same load"]
fn all_ten_thousand_aircraft_are_tracked_in_both_variants() {
    for variant in [LoadVariant::Conus, LoadVariant::Dense] {
        let mut cfg = config(variant, 10_000, 30);
        cfg.warmup_s = 30;
        let result = run(&cfg, |_| {}).unwrap();
        for sample in measured(&result) {
            assert_eq!(
                sample.tracks, 10_000,
                "{variant:?} second {}",
                sample.second
            );
        }
        assert_eq!(losses(&result), 0, "{variant:?}");
    }
}

fn small_gap_config() -> RunConfig {
    let mut cfg = config(LoadVariant::Conus, 300, 0);
    cfg.warmup_s = 12;
    cfg
}

// REQ: OA-REG-061
#[test]
fn a_gap_of_any_length_is_taken_on_a_table_of_one_cutoff() {
    // The table holds the rows at the cutoff's own time, not the rows of the gap before it: a
    // 30 s gap of 300 aircraft gives about 9,000 tick rows, and a table of exactly the tracks
    // (one tick row each at the cutoff) takes it. Every aircraft is still tracked (coasting, not
    // dropped: the tracker drops one only after 60 s without an update).
    // 300 aircraft that nothing backs need a table of 300 plus its reserve (OA-TRK-450): 342 places
    // keep a reserve of 42 (an eighth), so 342 - 42 = 300 unbacked aircraft are tracked.
    let mut small = RegionalRunProfile::scale_tracks();
    small.surveillance.max_tracks = 342;
    small.surveillance.max_drain_rows = 342;
    let taken = gap_probe(&small_gap_config(), small, 30).unwrap();
    assert_eq!(taken.refusal, None);
    assert_eq!(taken.tracks_before, 300);
    assert_eq!(taken.tracks_after, 300);
    let scale = gap_probe(&small_gap_config(), RegionalRunProfile::scale_tracks(), 30).unwrap();
    assert_eq!(scale.refusal, None);
    assert_eq!(scale.tracks_after, 300);
}

// REQ: OA-REG-061
#[test]
fn the_profile_ceilings_are_admitted_and_one_past_each_is_refused() {
    let build = |profile: RegionalRunProfile| {
        let model = oa_regional_session::cli::synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        oa_regional_session::runtime::regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 390_000_000,
                centre_lon_e7: -960_000_000,
                range_nm: 1_600.0,
            },
            profile,
        )
    };
    let at_limit = RegionalRunProfile::scale_tracks();
    assert!(build(at_limit).is_ok());
    let mut tracks = at_limit;
    tracks.surveillance.max_tracks = MAX_OFFLINE_TRACKS + 1;
    tracks.surveillance.max_candidate_pairs = MAX_OFFLINE_CANDIDATE_PAIRS;
    let error = build(tracks).err().unwrap();
    assert!(error.contains("track capacity"), "{error}");
    let mut empty = at_limit;
    empty.surveillance.max_tracks = 0;
    assert!(build(empty).err().unwrap().contains("track capacity"));
    let mut pairs = at_limit;
    pairs.surveillance.max_candidate_pairs = MAX_OFFLINE_CANDIDATE_PAIRS + 1;
    assert!(build(pairs).is_err());
    // The table holds what the grid can emit in a cycle, up to the ceiling. One fewer slot is
    // refused; every pair of the tracks is more than needed and still admitted.
    let mut short = at_limit;
    short.surveillance.max_candidate_pairs = required_candidate_capacity(
        MAX_OFFLINE_TRACKS,
        at_limit.surveillance.max_ca_work_per_frame,
    ) - 1;
    assert!(
        build(short).is_err(),
        "fewer slots than the pairs one cycle can find"
    );
    let mut all = at_limit;
    all.surveillance.max_candidate_pairs = MAX_OFFLINE_CANDIDATE_PAIRS;
    assert!(build(all).is_ok());
    // A smaller work budget shrinks the need with it.
    let mut work = at_limit;
    work.surveillance.max_ca_work_per_frame = 1_000;
    work.surveillance.max_candidate_pairs = 1_000;
    assert!(build(work).is_ok());
    work.surveillance.max_candidate_pairs = 999;
    assert!(build(work).is_err());
    let mut rows = at_limit;
    rows.surveillance.max_drain_rows = MAX_OFFLINE_DRAIN_ROWS + 1;
    assert!(build(rows).is_err());
}

// REQ: OA-REG-061
#[test]
#[ignore = "full scale: a minute in the test profile"]
fn a_sixty_second_gap_at_ten_thousand_tracks_is_taken_on_the_cutoff_sized_table() {
    let mut cfg = config(LoadVariant::Conus, 10_000, 0);
    cfg.warmup_s = 30;
    let taken = gap_probe(&cfg, RegionalRunProfile::scale_tracks(), 60).unwrap();
    assert_eq!(taken.refusal, None);
    assert_eq!(taken.tracks_before, 10_000);
    // The table of the tracks alone takes the same gap: its tick rows are not stored.
    let mut small = RegionalRunProfile::scale_tracks();
    small.surveillance.max_drain_rows = MAX_OFFLINE_TRACKS;
    let held = gap_probe(&cfg, small, 60).unwrap();
    assert_eq!(held.refusal, None);
    assert_eq!(held.tracks_after, taken.tracks_after);
}

fn evidence(count: usize) -> Vec<FlightEvidence> {
    (0..count)
        .map(|i| FlightEvidence {
            address: 0x10_0000 + i as u32,
            claimants: 0,
            view: None,
            trajectory: None,
            vertical_profile: NO_VERTICAL_PROFILE,
            vertical_note: VerticalNote::None,
            refusal: None,
        })
        .collect()
}

// REQ: OA-REG-061
#[test]
fn controller_views_follow_the_track_count_up_to_the_display_view_limit() {
    let mut generation = 0;
    let at_limit = current_views(
        &[],
        &evidence(MAX_TARGET_VIEWS),
        &mut generation,
        MAX_TARGET_VIEWS,
    )
    .unwrap();
    assert_eq!(at_limit.len(), MAX_TARGET_VIEWS);
    // One past the limit, whether the capacity or the rows exceed it.
    assert!(current_views(
        &[],
        &evidence(MAX_TARGET_VIEWS + 1),
        &mut generation,
        MAX_TARGET_VIEWS + 1
    )
    .is_err());
    assert!(current_views(
        &[],
        &evidence(MAX_TARGET_VIEWS + 1),
        &mut generation,
        MAX_TARGET_VIEWS
    )
    .is_err());
    assert!(current_views(&[], &evidence(10), &mut generation, 0).is_err());
    // Rows past the capacity, and prior rows past it, are refused; rows equal to it are taken.
    assert!(current_views(&[], &evidence(11), &mut generation, 10).is_err());
    assert!(current_views(&at_limit, &evidence(10), &mut generation, 10).is_err());
    let ten = current_views(&[], &evidence(10), &mut generation, 10).unwrap();
    let again = current_views(&ten, &evidence(10), &mut generation, 10).unwrap();
    assert_eq!(ten, again, "unchanged rows keep their generations");
}

// REQ: OA-REG-061
#[test]
fn operator_input_is_bounded_by_the_display_view_limit_not_the_flight_table() {
    let line = "v1\t1000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tCOMMAND\tPLAN00000001\t1\t1\t1\tASSIGNED\t12000";
    let event = parse_event_line(line).unwrap();
    let request = OperatorCommand {
        plan_id: *b"PLAN00000001",
        target_generation: 1,
        view_sequence: 1,
        actor_unit: 1,
        intent: Intent::SetAssignedAltitude(12_000),
    };
    let key = FlightIdentity {
        gufi: [0; 16],
        aircraft_address: 1,
        centre: *b"ZAU1",
        plan_id: [0; 12],
    };
    let view = TargetView {
        address: 1,
        generation: 1,
        identity_claims: 0,
        identity_present: 0,
        reserved: 0,
        identity: key,
    };
    let track = ObservedTrack {
        state_ns: 0,
        newest_source_ns: 0,
        address: 1,
        lat_e7: 0,
        lon_e7: 0,
        altitude_ft: 0,
        vertical_rate_fpm: 0,
        east_mmps: 0,
        north_mmps: 0,
        r95_mm: 0,
    };
    let budget = |views: usize, observed: usize| {
        let mut driver = flight_driver_new(FlightDriverConfig {
            flight_capacity: 2,
            refusal_log_capacity: 1,
            conflict_log_capacity: 1,
        })
        .unwrap();
        let mut state = interaction_new();
        dispatch(
            &mut driver,
            &mut state,
            ControllerFrame {
                views: &vec![view; views],
                observed: &vec![track; observed],
                view_sequence: 1,
                positions: Default::default(),
                stamp: Stamp::default(),
                unaudited_ok: true,
            },
            &event,
            request,
        )
        .refusal
    };
    let over = "operator input budget exceeded";
    // At the limit (far above the two-flight table) the request is judged on its merits.
    assert_ne!(budget(MAX_TARGET_VIEWS, MAX_TARGET_VIEWS), over);
    assert_eq!(budget(MAX_TARGET_VIEWS + 1, 1), over);
    assert_eq!(budget(1, MAX_TARGET_VIEWS + 1), over);
}
