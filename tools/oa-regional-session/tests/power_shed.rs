//! The drill of the power shed (row w5-13, OA-REG-117 to OA-REG-124, `docs/design/POWER_SHED.md`).
//!
//! The same recorded input is run twice through the real runtime and a real input log: once on
//! mains, and once with a `Power` record at a chosen cutoff and a mains-return record later. The
//! drill shows that every safety output of the two runs is identical (the tracks and their flags,
//! the conflict alerts and the terrain warnings, the feeds, the flight rows, the statuses but kind
//! 25, the alerts of every net but the probe's), that the non-safety output is absent exactly
//! while the host is on battery and back after it, that a replay of the log skips the same pieces,
//! and that the safety stages' measured time on battery is not above the time on mains by more
//! than the rule of `tools/check_time_budgets.py` (its constants are repeated below).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_reference_display::stage_clock::{self, STAGE_COUNT};
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::frame_work::{FrameShed, FrameWork, Power, WorkClass, ALL};
use oa_regional_session::host_faults::CLASS_LATE;
use oa_regional_session::input_log::{replay_log, Evidence, LogInput, LoggedSession};
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_frame_work, RegionalFrame,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};

const SEED: u64 = 20_261_220;
const AIRCRAFT: usize = 20;
/// The cutoffs of a run, the cutoff before which the power is lost and the one before which it
/// returns: battery frames are LOSS to RETURN - 1.
const SECONDS: u32 = 40;
const LOSS: u32 = 11;
const RETURN: u32 = 26;
const BATTERY: Power = Power {
    on_mains: false,
    runtime_left_s: 2_700,
};

/// What one cutoff of a run gave.
struct Cut {
    second: u32,
    /// The safety outputs of the frame, as one digest.
    safety: [u8; 32],
    /// The statuses but kind 25.
    statuses: Vec<(u8, u8, String)>,
    /// The texts of the statuses of kind 25.
    shed_statuses: Vec<String>,
    /// Whether the frame carried a conflict probe cycle, and how many pairs the rate histograms
    /// of the session had taken by the end of the frame.
    probe: bool,
    rate_pairs: u64,
    shed: FrameShed,
    /// The non-safety pieces that began before the last safety piece.
    early: Vec<FrameWork>,
    /// The ranks the frame shed.
    ranks: Vec<u8>,
    state: [u8; 32],
}

struct Run {
    cuts: Vec<Cut>,
    log: Vec<u8>,
}

/// The safety outputs of a frame and of the presentation frame made of it.
fn safety_digest(frame: &RegionalFrame) -> [u8; 32] {
    let s = &frame.surveillance;
    let text = format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        s.tracks,
        s.flags,
        s.ca_open,
        s.ca_closed,
        s.ca_altitude_lost,
        s.ca_suppressed,
        s.msaw,
        s.msaw_markers,
        s.feeds,
        s.terrain_inhibits,
        frame.flight_data,
        frame.final_monitor,
        frame.controller_views,
    );
    oa_sha256::sha256(text.as_bytes())
}

/// One run of `SECONDS` cutoffs of the same recorded input. `power` gives the records written
/// before a cutoff, `late` the late-frame notices.
fn run(
    power: &[(u32, Power)],
    late: &[(u32, i64)],
    with_stages: bool,
) -> (Run, Vec<[u64; STAGE_COUNT]>) {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: AIRCRAFT,
        variant: LoadVariant::Dense,
    });
    let runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).expect("runtime");
    let mut session = LoggedSession::new(runtime, Vec::new(), 100_000, 1 << 30).unwrap();
    let mut cuts = Vec::new();
    let mut stages = Vec::new();
    stage_clock::set_enabled(with_stages);
    for second in 1..=SECONDS {
        if let Some((_, power)) = power.iter().find(|(at, _)| *at == second) {
            session
                .apply(&LogInput::Power {
                    on_mains: power.on_mains,
                    runtime_left_s: power.runtime_left_s,
                })
                .unwrap();
        }
        if let Some((_, value)) = late.iter().find(|(at, _)| *at == second) {
            session
                .apply(&LogInput::HostNotice {
                    class: CLASS_LATE,
                    value: *value,
                })
                .unwrap();
        }
        let batch = load.batch(second).unwrap();
        let stamp = Stamp {
            wall_ms: i64::from(second) * 1_000,
            monotonic_ns: u64::from(second) * 1_000_000_000,
        };
        stage_clock::begin_step();
        let applied = session
            .apply(&LogInput::Step { batch, stamp })
            .expect("the step");
        if with_stages {
            stages.push(stage_clock::take());
        }
        let frame = applied.frame.expect("a frame");
        let state = match applied.evidence {
            Evidence::Frame { state, .. } => state,
            other => panic!("not a frame: {other:?}"),
        };
        let presented = session.runtime.presentation_frame().unwrap();
        let statuses = presented
            .statuses
            .iter()
            .filter(|s| s.kind != dif::STATUS_SHED)
            .map(|s| (s.kind, s.subject, s.text.as_str().to_owned()))
            .collect();
        let shed_statuses = presented
            .statuses
            .iter()
            .filter(|s| s.kind == dif::STATUS_SHED)
            .map(|s| s.text.as_str().to_owned())
            .collect();
        // The alerts of the nets that are not the probe's (3 and 9 are made only by the probe).
        let alerts: Vec<_> = presented
            .alerts
            .iter()
            .filter(|a| a.net != dif::NET_CONFLICT_PROBE && a.net != dif::NET_SPECIAL_USE_AIRSPACE)
            .map(|a| format!("{a:?}"))
            .collect();
        let mut safety = safety_digest(&frame).to_vec();
        safety.extend(oa_sha256::sha256(format!("{alerts:?}").as_bytes()));
        cuts.push(Cut {
            second,
            safety: oa_sha256::sha256(&safety),
            statuses,
            shed_statuses,
            probe: frame.conflict_probe.is_some(),
            rate_pairs: session.runtime.rate_stats().pairs().0,
            shed: frame.shed,
            early: regional_frame_work(&session.runtime).early_non_safety(),
            ranks: (0..4u8)
                .filter(|r| regional_frame_work(&session.runtime).rank_shed(*r))
                .collect(),
            state,
        });
    }
    stage_clock::set_enabled(false);
    let log = session.into_log().into_inner();
    (Run { cuts, log }, stages)
}

fn battery_frame(second: u32) -> bool {
    (LOSS..RETURN).contains(&second)
}

// REQ: OA-REG-118, OA-REG-124
#[test]
fn a_power_loss_and_return_change_no_safety_output_and_only_the_non_safety_work_comes_and_goes() {
    let (mains, _) = run(&[], &[], false);
    let (battery, _) = run(
        &[
            (LOSS, BATTERY),
            (RETURN, oa_regional_session::frame_work::MAINS),
        ],
        &[],
        false,
    );
    assert_eq!(mains.cuts.len(), SECONDS as usize);
    let mut probes_on_mains = 0;
    for (m, b) in mains.cuts.iter().zip(&battery.cuts) {
        assert_eq!(m.second, b.second);
        let on_battery = battery_frame(b.second);
        // Every safety output is identical, frame for frame, apart from the status of kind 25.
        assert_eq!(m.safety, b.safety, "safety output of cutoff {}", b.second);
        assert_eq!(m.statuses, b.statuses, "statuses of cutoff {}", b.second);
        assert!(m.shed_statuses.is_empty());
        assert_eq!(m.shed.skipped, 0);
        // The status of kind 25 is there exactly while the host is on battery.
        if on_battery {
            assert_eq!(
                b.shed_statuses,
                ["ON BATTERY 45 MIN, SHED: STATS ADSB QUAR PROBE"],
                "cutoff {}",
                b.second
            );
            for work in [
                FrameWork::RateStats,
                FrameWork::AdsbCheck,
                FrameWork::ConflictProbe,
            ] {
                assert!(b.shed.was_skipped(work), "{work:?} at cutoff {}", b.second);
            }
            assert!(!b.probe, "no probe cycle on battery (cutoff {})", b.second);
        } else {
            assert!(b.shed_statuses.is_empty(), "cutoff {}", b.second);
            assert_eq!(b.shed.skipped, 0, "cutoff {}", b.second);
            assert_eq!(m.probe, b.probe, "probe cycle of cutoff {}", b.second);
        }
        // No safety piece is ever skipped.
        for work in ALL.iter().filter(|w| w.class() == WorkClass::Safety) {
            assert!(!b.shed.was_skipped(*work));
        }
        probes_on_mains += usize::from(m.probe);
    }
    assert!(probes_on_mains >= 4, "the load must hold probe cycles");
    // The probe cycles that fall on battery frames are the ones that are missing.
    let missing = mains
        .cuts
        .iter()
        .zip(&battery.cuts)
        .filter(|(m, b)| m.probe && !b.probe)
        .count();
    assert!(
        missing >= 2,
        "{missing} probe cycles fell in the battery window"
    );
    // The rate histograms take nothing while on battery and take pairs again after.
    let pairs = |run: &Run, second: u32| run.cuts[(second - 1) as usize].rate_pairs;
    assert_eq!(pairs(&battery, LOSS - 1), pairs(&mains, LOSS - 1));
    assert_eq!(pairs(&battery, RETURN - 1), pairs(&battery, LOSS - 1));
    assert!(pairs(&mains, RETURN - 1) > pairs(&mains, LOSS - 1));
    assert!(pairs(&battery, SECONDS) > pairs(&battery, RETURN - 1));
    // The count of frames each piece was skipped in runs to the end of the run.
    let last = battery.cuts.last().unwrap();
    assert_eq!(
        last.shed.total(FrameWork::ConflictProbe),
        u64::from(RETURN - LOSS)
    );
    assert_eq!(last.shed.total(FrameWork::ModeCIntruder), 0);
}

// REQ: OA-REG-122
#[test]
fn a_replay_of_the_log_skips_the_same_pieces_in_the_same_frames() {
    let (live, _) = run(
        &[
            (LOSS, BATTERY),
            (RETURN, oa_regional_session::frame_work::MAINS),
        ],
        &[],
        false,
    );
    let mut fresh = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).unwrap();
    assert_eq!(
        regional_adaptation_sha256(&fresh),
        regional_adaptation_sha256(
            &new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).unwrap()
        )
    );
    let evidence = replay_log(&mut fresh, &live.log).expect("the log verifies");
    let replayed: Vec<[u8; 32]> = evidence
        .iter()
        .filter_map(|e| match e {
            Evidence::Frame { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    let recorded: Vec<[u8; 32]> = live.cuts.iter().map(|c| c.state).collect();
    // The state digest holds the picture, banner and kind 25 line included: it is the same.
    assert_eq!(replayed, recorded);
    // And the pieces skipped are the same: what the histograms took and the count of skips.
    assert_eq!(
        fresh.rate_stats().pairs().0,
        live.cuts.last().unwrap().rate_pairs
    );
    assert_eq!(
        regional_frame_work(&fresh)
            .frame_record()
            .total(FrameWork::ConflictProbe),
        live.cuts
            .last()
            .unwrap()
            .shed
            .total(FrameWork::ConflictProbe)
    );
}

// REQ: OA-REG-123
#[test]
fn the_non_safety_work_that_runs_in_a_frame_runs_after_the_safety_work_but_for_the_two_that_cannot()
{
    let (mains, _) = run(&[], &[], false);
    // Of the work that runs in the frame loop, one piece (the description of the ADS-B check) is
    // after every safety piece. Two cannot be moved without changing an output:
    // - the rate histograms are fed from the state an event's application changes in the next
    //   statement, so they are taken inside the application of the events;
    // - the probe's cycle is read by the frame's assembly (its alerts are rows of the presentation
    //   frame), so it runs before it.
    for cut in &mains.cuts {
        let mut early = cut.early.clone();
        early.sort();
        early.dedup();
        assert!(
            early.iter().all(|w| matches!(
                w,
                FrameWork::RateStats | FrameWork::ConflictProbe | FrameWork::QuarantineRecords
            )),
            "cutoff {}: non-safety work before the last safety piece: {early:?}",
            cut.second
        );
    }
    assert!(mains
        .cuts
        .iter()
        .any(|c| c.early.contains(&FrameWork::ConflictProbe)));
    assert!(mains
        .cuts
        .iter()
        .all(|c| !c.early.contains(&FrameWork::AdsbCheck)));
}

// REQ: OA-REG-119
#[test]
fn late_frames_shed_the_ranks_in_order_and_change_no_safety_output() {
    let (mains, _) = run(&[], &[], false);
    // A late notice stands from cutoff 8 and is cleared at cutoff 20.
    let (late, _) = run(&[], &[(8, 200), (20, 0)], false);
    let ranks = |cut: &Cut| cut.ranks.clone();
    for (m, l) in mains.cuts.iter().zip(&late.cuts) {
        assert_eq!(m.safety, l.safety, "safety output of cutoff {}", l.second);
        // The late notice itself is the host fault status of kind 24, which a late run has.
        let others: Vec<_> = l
            .statuses
            .iter()
            .filter(|s| s.0 != dif::STATUS_HOST_FAULT)
            .cloned()
            .collect();
        assert_eq!(m.statuses, others, "statuses of cutoff {}", l.second);
    }
    // The first late frame sheds rank 0, each further one rank more, to rank 3; after the clear
    // one rank a frame comes back. The status says nothing until the probe (rank 3) is shed.
    let at = |second: u32| &late.cuts[(second - 1) as usize];
    assert!(ranks(at(7)).is_empty());
    assert_eq!(ranks(at(8)), [0]);
    assert_eq!(ranks(at(9)), [0, 1]);
    assert_eq!(ranks(at(10)), [0, 1, 2]);
    assert_eq!(ranks(at(11)), [0, 1, 2, 3]);
    for second in 8..=10 {
        assert!(at(second).shed_statuses.is_empty(), "cutoff {second}");
    }
    for second in 11..=19 {
        assert_eq!(at(second).shed_statuses, ["SHED: PROBE"], "cutoff {second}");
    }
    // What a rank holds is skipped from the frame its rank is shed: the histograms at once, the
    // ADS-B description at the second rank, the probe at the last. The skips are in the frame's
    // record and its counts whether or not the status says so.
    assert!(at(8).shed.was_skipped(FrameWork::RateStats));
    assert!(!at(8).shed.was_skipped(FrameWork::AdsbCheck));
    assert!(at(9).shed.was_skipped(FrameWork::AdsbCheck));
    assert!(!at(10).shed.was_skipped(FrameWork::ConflictProbe));
    assert!(at(11).shed.was_skipped(FrameWork::ConflictProbe));
    assert!(at(9).shed.total(FrameWork::RateStats) >= 2);
    assert_eq!(ranks(at(19)), [0, 1, 2, 3]);
    assert_eq!(ranks(at(20)), [0, 1, 2]);
    assert!(!at(20).shed.was_skipped(FrameWork::ConflictProbe));
    assert!(at(20).shed_statuses.is_empty());
    assert_eq!(ranks(at(22)), [0]);
    assert!(ranks(at(23)).is_empty());
}

// ---- the time budget rule of tools/check_time_budgets.py ----

const MEDIAN_RATIO: f64 = 1.25;
const ROUND_RATIO: f64 = 1.10;
const MIN_SHARE: f64 = 0.05;
const MID_SHARE: f64 = 0.01;
const WIDE_MEDIAN_RATIO: f64 = 1.40;
const WIDE_ROUND_RATIO: f64 = 1.20;
const ROUNDS: usize = 5;

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The stage's judgement by the rule: `Some(ratio)` when it fails.
fn slowed(head: &[f64], base: &[f64], base_whole: &[f64]) -> Option<f64> {
    let share = median(
        &mut base
            .iter()
            .zip(base_whole)
            .map(|(b, w)| b / w)
            .collect::<Vec<_>>(),
    );
    let ratios: Vec<f64> = head.iter().zip(base).map(|(h, b)| h / b.max(1.0)).collect();
    let mid = median(&mut ratios.clone());
    let (median_limit, round_limit) = if share >= MIN_SHARE {
        (MEDIAN_RATIO, ROUND_RATIO)
    } else if share >= MID_SHARE {
        (WIDE_MEDIAN_RATIO, WIDE_ROUND_RATIO)
    } else {
        return None;
    };
    (mid >= median_limit && ratios.iter().all(|r| *r >= round_limit)).then_some(mid)
}

/// The nanoseconds each stage took over the frames of the window, and the whole step's.
fn window(stages: &[[u64; STAGE_COUNT]], from: u32, to: u32) -> [f64; STAGE_COUNT] {
    let mut totals = [0f64; STAGE_COUNT];
    for second in from..to {
        for (total, ns) in totals.iter_mut().zip(&stages[(second - 1) as usize]) {
            *total += *ns as f64;
        }
    }
    totals
}

// REQ: OA-REG-124
#[test]
fn the_safety_stages_on_battery_take_no_more_time_than_on_mains_by_the_budget_rule() {
    // Paired rounds, mains then battery, as the CI job pairs head and base. The window is the
    // battery frames; the mains run's same frames are the base.
    let mut base: Vec<[f64; STAGE_COUNT]> = Vec::new();
    let mut head: Vec<[f64; STAGE_COUNT]> = Vec::new();
    for _ in 0..ROUNDS {
        let (_, mains) = run(&[], &[], true);
        let (_, battery) = run(
            &[
                (LOSS, BATTERY),
                (RETURN, oa_regional_session::frame_work::MAINS),
            ],
            &[],
            true,
        );
        base.push(window(&mains, LOSS, RETURN));
        head.push(window(&battery, LOSS, RETURN));
    }
    let names = oa_reference_display::stage_clock::STAGE_NAMES;
    let probe = names.iter().position(|n| *n == "conflict probe").unwrap();
    let whole: Vec<f64> = base.iter().map(|r| r.iter().sum()).collect();
    let mut report = String::from("stage\tmains_us\tbattery_us\tratio\tshare\n");
    let mut failures = Vec::new();
    for (stage, name) in names.iter().enumerate() {
        let base_s: Vec<f64> = base.iter().map(|r| r[stage]).collect();
        let head_s: Vec<f64> = head.iter().map(|r| r[stage]).collect();
        let (b, h) = (median(&mut base_s.clone()), median(&mut head_s.clone()));
        let total = median(&mut whole.clone());
        report.push_str(&format!(
            "{name}\t{:.0}\t{:.0}\t{:.3}\t{:.4}\n",
            b / 1_000.0,
            h / 1_000.0,
            h / b.max(1.0),
            b / total
        ));
        if stage != probe && b > 0.0 {
            if let Some(ratio) = slowed(&head_s, &base_s, &whole) {
                failures.push(format!("{name}: median battery/mains ratio {ratio:.3}"));
            }
        }
    }
    eprintln!("{report}");
    assert!(
        failures.is_empty(),
        "stages slowed on battery: {failures:?}"
    );
    // And the shed is what makes the whole step cheaper: the probe stage is gone on battery.
    let probe_head: f64 = head.iter().map(|r| r[probe]).sum();
    let probe_base: f64 = base.iter().map(|r| r[probe]).sum();
    assert!(probe_head < probe_base, "{probe_head} against {probe_base}");
}
