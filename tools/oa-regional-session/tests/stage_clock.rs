//! The stage clock of the scale tool: exact charging by stage, brackets that nest without
//! counting a nanosecond twice, a dead bracket when off, and a run whose frames are the same with
//! the clock on and off.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::runtime::RegionalFrame;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_run::{run_observed, FrameSample, RunConfig};
use oa_regional_session::stage_clock::{
    begin_step, enter, enter_at, is_enabled, leave, leave_at, set_enabled, stage_index, take, Mark,
    Recorder, Stage, EMPTY, STAGE_COUNT, STAGE_NAMES,
};
use std::time::{Duration, Instant};

const ALL: [Stage; STAGE_COUNT] = [
    Stage::TrackerAdvance,
    Stage::PrepareRows,
    Stage::ConflictAlert,
    Stage::Msaw,
    Stage::ScopeBuild,
    Stage::Declutter,
    Stage::Raster,
    Stage::Digest,
    Stage::Plan,
    Stage::ApplyEvents,
    Stage::FrameSetup,
    Stage::FinishOther,
    Stage::FlightRows,
    Stage::ControllerViews,
    Stage::FlightData,
    Stage::FinalMonitor,
    Stage::ConflictProbe,
    Stage::PresentControls,
    Stage::FrameAssembly,
    Stage::SurveillanceEvents,
    Stage::DeclutterControls,
    Stage::RasterControls,
    Stage::Brightness,
    Stage::ControlsRows,
    Stage::ControlsTail,
    Stage::ScopeOverlays,
    Stage::ScopeTail,
    Stage::DigestControls,
    Stage::ScopeRows,
    Stage::ScopePrepare,
    Stage::ScopeMarks,
    Stage::ScopeMeasured,
    Stage::ScopeStore,
    Stage::RowCopy,
    Stage::TerrainLookup,
];

fn totals(pairs: &[(Stage, u64)]) -> [u64; STAGE_COUNT] {
    let mut out = [0; STAGE_COUNT];
    for (stage, ns) in pairs {
        out[stage_index(*stage)] = *ns;
    }
    out
}

// REQ: OA-REG-070

#[test]
fn stage_clock_names_follow_the_stage_order() {
    for (at, stage) in ALL.iter().enumerate() {
        assert_eq!(stage_index(*stage), at);
    }
    assert_eq!(STAGE_COUNT, 35);
    assert_eq!(
        STAGE_NAMES[stage_index(Stage::TerrainLookup)],
        "MSAW terrain lookups"
    );
    assert_eq!(
        STAGE_NAMES[stage_index(Stage::RowCopy)],
        "tracker output row copy"
    );
    assert_eq!(
        STAGE_NAMES[stage_index(Stage::TrackerAdvance)],
        "tracker advance"
    );
    for (stage, name) in [
        (Stage::ScopeRows, "scope build, rows"),
        (Stage::ScopePrepare, "scope build, prepare"),
        (Stage::ScopeMarks, "scope build, marks"),
        (Stage::ScopeMeasured, "scope build, measurement times"),
        (Stage::ScopeStore, "scope build, row store"),
    ] {
        assert_eq!(STAGE_NAMES[stage_index(stage)], name);
    }
    assert_eq!(STAGE_NAMES[stage_index(Stage::PrepareRows)], "prepare rows");
    assert_eq!(
        STAGE_NAMES[stage_index(Stage::ConflictAlert)],
        "conflict alert"
    );
    assert_eq!(STAGE_NAMES[stage_index(Stage::Msaw)], "MSAW");
    assert_eq!(STAGE_NAMES[stage_index(Stage::ScopeBuild)], "scope build");
    assert_eq!(STAGE_NAMES[stage_index(Stage::Declutter)], "declutter");
    assert_eq!(STAGE_NAMES[stage_index(Stage::Raster)], "raster");
    assert_eq!(STAGE_NAMES[stage_index(Stage::Digest)], "digest");
    let added = [
        (Stage::Plan, "plan"),
        (Stage::ApplyEvents, "apply events"),
        (Stage::FrameSetup, "frame setup"),
        (Stage::FinishOther, "finish, other"),
        (Stage::FlightRows, "flight rows"),
        (Stage::ControllerViews, "controller views"),
        (Stage::FlightData, "flight data"),
        (Stage::FinalMonitor, "final monitor + CRDA"),
        (Stage::ConflictProbe, "conflict probe"),
        (Stage::PresentControls, "present controls, other"),
        (Stage::FrameAssembly, "frame assembly"),
        (Stage::SurveillanceEvents, "surveillance events"),
        (Stage::DeclutterControls, "declutter, controls redraw"),
        (Stage::RasterControls, "raster, controls redraw"),
        (Stage::Brightness, "brightness, controls redraw"),
        (Stage::ControlsRows, "controls rows"),
        (Stage::ControlsTail, "controls tail"),
        (Stage::ScopeOverlays, "scope overlays"),
        (Stage::ScopeTail, "scope tail"),
        (Stage::DigestControls, "digest, controls redraw"),
    ];
    for (stage, name) in added {
        assert_eq!(STAGE_NAMES[stage_index(stage)], name);
    }
}

// REQ: OA-REG-070

#[test]
fn a_bracket_charges_its_stage_from_enter_to_leave() {
    let mut r = EMPTY;
    let prev = enter_at(&mut r, Stage::Raster, 1_000);
    assert_eq!(prev, None);
    assert_eq!(r.current, Some(Stage::Raster));
    assert_eq!(r.since_ns, 1_000);
    leave_at(&mut r, prev, 1_750);
    assert_eq!(r.totals_ns, totals(&[(Stage::Raster, 750)]));
    assert_eq!(r.current, None);
    assert_eq!(r.since_ns, 1_750);
    // Time between brackets belongs to no stage.
    let prev = enter_at(&mut r, Stage::Digest, 5_000);
    leave_at(&mut r, prev, 5_001);
    assert_eq!(
        r.totals_ns,
        totals(&[(Stage::Raster, 750), (Stage::Digest, 1)])
    );
}

// REQ: OA-REG-070

#[test]
fn nested_brackets_never_count_a_nanosecond_twice() {
    let mut r = EMPTY;
    let outer = enter_at(&mut r, Stage::PrepareRows, 100);
    let inner = enter_at(&mut r, Stage::TrackerAdvance, 130);
    // The enclosing stage is the one to go back to, and it was charged up to the boundary.
    assert_eq!(inner, Some(Stage::PrepareRows));
    assert_eq!(r.totals_ns, totals(&[(Stage::PrepareRows, 30)]));
    leave_at(&mut r, inner, 180);
    assert_eq!(r.current, Some(Stage::PrepareRows));
    assert_eq!(
        r.totals_ns,
        totals(&[(Stage::PrepareRows, 30), (Stage::TrackerAdvance, 50)])
    );
    leave_at(&mut r, outer, 200);
    assert_eq!(
        r.totals_ns,
        totals(&[(Stage::PrepareRows, 50), (Stage::TrackerAdvance, 50)])
    );
    // The two stages add up to the 100 ns from the first enter to the last leave.
    assert_eq!(r.totals_ns.iter().sum::<u64>(), 200 - 100);
}

// REQ: OA-REG-070

#[test]
fn a_clock_that_stands_still_or_runs_back_charges_nothing_and_a_total_saturates() {
    let mut r = EMPTY;
    let prev = enter_at(&mut r, Stage::Declutter, 500);
    leave_at(&mut r, prev, 400);
    assert_eq!(r.totals_ns, [0; STAGE_COUNT]);
    let mut r = Recorder {
        totals_ns: totals(&[(Stage::Msaw, u64::MAX - 5)]),
        ..EMPTY
    };
    let prev = enter_at(&mut r, Stage::Msaw, 0);
    leave_at(&mut r, prev, 9);
    assert_eq!(r.totals_ns[stage_index(Stage::Msaw)], u64::MAX);
}

// REQ: OA-REG-070

#[test]
fn off_a_bracket_is_dead_and_reads_nothing() {
    set_enabled(false);
    assert!(!is_enabled());
    let mark = enter(Stage::Raster);
    assert_eq!(
        mark,
        Mark {
            live: false,
            prev: None
        }
    );
    std::thread::sleep(Duration::from_millis(1));
    leave(mark);
    assert_eq!(take(), [0; STAGE_COUNT]);
    // Turning it on later starts from nothing.
    set_enabled(true);
    assert!(is_enabled());
    assert_eq!(take(), [0; STAGE_COUNT]);
    set_enabled(false);
}

// REQ: OA-REG-070

#[test]
fn on_nested_brackets_stay_inside_the_elapsed_time_and_take_clears() {
    set_enabled(true);
    begin_step();
    let started = Instant::now();
    let outer = enter(Stage::PrepareRows);
    assert!(outer.live);
    assert_eq!(outer.prev, None);
    std::thread::sleep(Duration::from_millis(3));
    let inner = enter(Stage::TrackerAdvance);
    assert_eq!(inner.prev, Some(Stage::PrepareRows));
    std::thread::sleep(Duration::from_millis(4));
    leave(inner);
    leave(outer);
    let elapsed = u64::try_from(started.elapsed().as_nanos()).unwrap();
    let got = take();
    assert!(got[stage_index(Stage::PrepareRows)] >= 3_000_000);
    assert!(got[stage_index(Stage::TrackerAdvance)] >= 4_000_000);
    // A double count would put the sum past the time that really passed.
    assert!(got.iter().sum::<u64>() <= elapsed);
    assert_eq!(take(), [0; STAGE_COUNT]);
    set_enabled(false);
}

// REQ: OA-REG-070

#[test]
fn a_new_step_closes_a_stage_an_error_left_open() {
    set_enabled(true);
    begin_step();
    let _open = enter(Stage::Raster);
    begin_step();
    let mark = enter(Stage::Digest);
    assert_eq!(mark.prev, None);
    leave(mark);
    let got = take();
    assert_eq!(got[stage_index(Stage::Raster)], 0);
    set_enabled(false);
}

fn small(render: bool, msaw: bool) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 20_261_201,
            aircraft: 60,
            variant: LoadVariant::Conus,
        },
        seconds: 6,
        warmup_s: 12,
        render,
        msaw,
        ca_reference: false,
    }
}

/// Every frame as the text its own `Debug` prints and its hash, and every sample.
fn run_with(config: &RunConfig, clock: bool) -> (Vec<(String, [u8; 32])>, Vec<FrameSample>) {
    set_enabled(clock);
    let mut frames = Vec::new();
    let (result, _) = run_observed(
        config,
        false,
        |_| {},
        |frame: &RegionalFrame| {
            frames.push((format!("{frame:?}"), frame.surveillance.frame_sha256));
        },
    )
    .unwrap();
    set_enabled(false);
    (frames, result.frames)
}

// REQ: OA-REG-070

#[test]
fn the_stage_clock_on_and_off_gives_identical_frames_and_evidence() {
    for (render, msaw) in [(false, false), (true, true)] {
        let config = small(render, msaw);
        let (off, off_samples) = run_with(&config, false);
        let (on, on_samples) = run_with(&config, true);
        assert_eq!(off.len(), 18);
        assert_eq!(off, on, "render {render} msaw {msaw}");
        assert!(off_samples.iter().all(|s| s.stage_ns == [0; STAGE_COUNT]));
        for sample in &on_samples {
            let inside: u64 = sample.stage_ns.iter().sum();
            assert!(inside > 0);
            assert!(inside <= sample.step_ns);
            // The stage every step runs.
            assert!(sample.stage_ns[stage_index(Stage::PrepareRows)] > 0);
            // The frame is drawn and digested once, by the controls redraw: the finish's own
            // raster and digest stages run only where there is no scope to draw.
            assert_eq!(
                sample.stage_ns[stage_index(Stage::Digest)] > 0,
                !render,
                "Digest render {render}"
            );
            assert_eq!(
                sample.stage_ns[stage_index(Stage::DigestControls)] > 0,
                render,
                "DigestControls render {render}"
            );
            // The stages a drawn run with terrain adds, and that a plain run leaves at zero.
            for stage in [
                Stage::ScopeBuild,
                Stage::Declutter,
                Stage::RasterControls,
                Stage::Msaw,
            ] {
                assert_eq!(
                    sample.stage_ns[stage_index(stage)] > 0,
                    render && msaw,
                    "{stage:?} render {render} msaw {msaw}"
                );
            }
        }
    }
}
