//! The drill of the power shed with a node configured (row w5-13 part 2, OA-REG-131 to OA-REG-134,
//! `docs/design/POWER_SHED.md`, "Part 2: the node network").
//!
//! The dense load of `power_shed.rs` runs through the real runtime and a real input log in four
//! ways: with no node on mains (the reference), with a node told of on mains, with a node on
//! battery from cutoff 11 to 25 and with a node under a late frame from cutoff 8 to 19. It shows
//! that telling the session of a node changes no frame while nothing is shed, that every safety
//! output stays that of the reference when the node's rank is shed, that the status names NODE
//! first and only with a node, that the first late frame sheds the node and no piece, and that a
//! replay of the log gives the same states.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::frame_work::{FrameWork, Power, MAINS};
use oa_regional_session::host_faults::CLASS_LATE;
use oa_regional_session::input_log::{replay_log, Evidence, LogInput, LoggedSession, StreamReader};
use oa_regional_session::input_log_audit::AuditInput;
use oa_regional_session::input_log_host::NODE_AFTER_START;
use oa_regional_session::input_log_recover::recover_prefix;
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_frame_work, RegionalFrame,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};

const SEED: u64 = 20_261_220;
const SECONDS: u32 = 40;
const LOSS: u32 = 11;
const RETURN: u32 = 26;
const BATTERY: Power = Power {
    on_mains: false,
    runtime_left_s: 5_400,
};
/// The cutoffs a late notice stands for, as `power_shed.rs` does.
const LATE_FROM: u32 = 8;
const LATE_TO: u32 = 20;

/// What one cutoff gave.
struct Cut {
    second: u32,
    safety: [u8; 32],
    /// The statuses but kind 25, the texts of kind 25.
    statuses: Vec<(u8, u8, String)>,
    shed_statuses: Vec<String>,
    skipped: u64,
    node_shed: bool,
    state: [u8; 32],
    /// The evidence of the frame: the digests of its bytes, its pixels, its state and its alerts.
    published: Evidence,
}

struct Run {
    cuts: Vec<Cut>,
    log: Vec<u8>,
}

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

/// One run of `SECONDS` cutoffs; `node` tells the session of a node first, `power` and `late` as
/// in `power_shed.rs`.
fn run(node: bool, power: &[(u32, Power)], late: &[(u32, i64)]) -> Run {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).expect("runtime");
    let mut session = LoggedSession::new(runtime, Vec::new(), 100_000, 1 << 30).unwrap();
    if node {
        session.apply(&LogInput::Node).unwrap();
    }
    let mut cuts = Vec::new();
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
        let applied = session
            .apply(&LogInput::Step { batch, stamp })
            .expect("the step");
        let frame = applied.frame.expect("a frame");
        let published = applied.evidence;
        let state = match published {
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
            skipped: frame.shed.skipped,
            node_shed: regional_frame_work(&session.runtime).node_shed(),
            state,
            published,
        });
    }
    let log = session.into_log().into_inner();
    Run { cuts, log }
}

fn battery_run(node: bool) -> Run {
    run(node, &[(LOSS, BATTERY), (RETURN, MAINS)], &[])
}

// REQ: OA-REG-131
#[test]
fn telling_the_session_of_a_node_changes_no_frame_while_nothing_is_shed() {
    // Derivation: the same load, on mains, with and without the node told of. Every frame, its
    // state digest, its statuses and what it skipped are the same, so a session that is never
    // told is the bytes it was and one that is told changes none until a rank is shed.
    let (plain, with) = (run(false, &[], &[]), run(true, &[], &[]));
    for (a, b) in plain.cuts.iter().zip(&with.cuts) {
        assert_eq!(a.state, b.state, "state of cutoff {}", a.second);
        assert_eq!(a.safety, b.safety);
        assert_eq!(a.statuses, b.statuses);
        assert_eq!(a.shed_statuses, b.shed_statuses);
        assert_eq!(a.skipped, b.skipped);
        assert!(!a.node_shed && !b.node_shed);
    }
    assert!(with.log.len() > plain.log.len(), "the log says of the node");
}

// REQ: OA-REG-134
#[test]
fn on_battery_every_safety_output_is_the_reference_s_and_the_node_is_shed_exactly_then() {
    // Derivation: the reference is the run on mains with no node. With a node configured and the
    // host on battery from cutoff 11 to 25 every safety output of every frame is the reference's
    // (a node is shed and no safety work is), the node's rank is shed exactly in those frames, and
    // what the pieces skip is what they skip with no node (the pieces are shed on battery
    // whatever the node).
    let reference = run(false, &[], &[]);
    let (plain, with) = (battery_run(false), battery_run(true));
    for ((r, p), w) in reference.cuts.iter().zip(&plain.cuts).zip(&with.cuts) {
        assert_eq!(r.safety, w.safety, "safety output of cutoff {}", w.second);
        assert_eq!(r.statuses, w.statuses, "statuses of cutoff {}", w.second);
        let on_battery = (LOSS..RETURN).contains(&w.second);
        assert_eq!(w.node_shed, on_battery, "node shed at cutoff {}", w.second);
        assert!(!p.node_shed);
        assert_eq!(p.skipped, w.skipped, "skips of cutoff {}", w.second);
    }
}

// REQ: OA-REG-133
#[test]
fn the_status_on_battery_names_the_node_first_only_when_a_node_is_configured() {
    // Derivation: kind 25 stands in the frames on battery and in no other; with a node its text
    // is MSG-743 with the names `NODE STATS ADSB QUAR PROBE`, with none the four names it has
    // always had.
    let (plain, with) = (battery_run(false), battery_run(true));
    for (p, w) in plain.cuts.iter().zip(&with.cuts) {
        if (LOSS..RETURN).contains(&w.second) {
            assert_eq!(
                w.shed_statuses,
                ["ON BATTERY 90 MIN, SHED: NODE STATS ADSB QUAR PROBE"],
                "cutoff {}",
                w.second
            );
            assert_eq!(
                p.shed_statuses,
                ["ON BATTERY 90 MIN, SHED: STATS ADSB QUAR PROBE"]
            );
        } else {
            assert!(w.shed_statuses.is_empty() && p.shed_statuses.is_empty());
        }
    }
}

/// The cutoff of `second` in a run.
fn at(run: &Run, second: u32) -> &Cut {
    &run.cuts[(second - 1) as usize]
}

// REQ: OA-REG-134
#[test]
fn the_first_late_frame_sheds_the_node_and_no_piece_and_a_replay_publishes_the_same_frames() {
    // Derivation: a late notice from cutoff 8 to 19. With a node, cutoff 8 sheds the node's rank
    // and skips no piece (the statistics go at cutoff 9, one rank a frame), where with no node
    // cutoff 8 already skips them; the node is shed while the notice stands and the frames after,
    // as the ranks come back one a frame, and every safety output is the reference's. A replay of
    // the log, by a runtime told nothing but what the log says, publishes the bytes of every
    // frame: the log records the node.
    let late = [(LATE_FROM, 200), (LATE_TO, 0)];
    let (reference, plain, with) = (
        run(false, &[], &[]),
        run(false, &[], &late),
        run(true, &[], &late),
    );
    assert_ne!(
        at(&plain, LATE_FROM).skipped,
        0,
        "no node: statistics shed at once"
    );
    assert_eq!(
        at(&with, LATE_FROM).skipped,
        0,
        "node: only the node's rank"
    );
    assert!(at(&with, LATE_FROM).node_shed);
    assert_ne!(
        at(&with, LATE_FROM + 1).skipped & (1 << FrameWork::RateStats.index()),
        0
    );
    for (r, w) in reference.cuts.iter().zip(&with.cuts) {
        assert_eq!(r.safety, w.safety, "safety output of cutoff {}", w.second);
    }
    assert!(!at(&with, SECONDS).node_shed, "restored by the end");
    let mut fresh = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).unwrap();
    let evidence = replay_log(&mut fresh, &with.log).expect("the log verifies");
    let replayed: Vec<&Evidence> = evidence
        .iter()
        .filter(|e| matches!(e, Evidence::Frame { .. }))
        .collect();
    let recorded: Vec<&Evidence> = with.cuts.iter().map(|c| &c.published).collect();
    assert_eq!(replayed, recorded);
}

// REQ: OA-REG-131
#[test]
fn a_node_told_of_after_the_first_cutoff_is_refused_and_so_is_the_log_that_says_so() {
    // Derivation: a session told of a node before its first cutoff takes it, also after another record
    // of the start. Told after the first cutoff it refuses. Its log holds the record all the same, as it holds every input, and a
    // reader refuses it there, at record 1; recovery does not cut it off as a torn end.
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let runtime =
        || new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).expect("runtime");
    let step = LogInput::Step {
        batch: load.batch(1).unwrap(),
        stamp: Stamp {
            wall_ms: 1_000,
            monotonic_ns: 1_000_000_000,
        },
    };
    let log = |inputs: &[LogInput]| {
        let mut session = LoggedSession::new(runtime(), Vec::new(), 100_000, 1 << 30).unwrap();
        let mut last = Evidence::NoFrame;
        for input in inputs {
            last = session.apply(input).unwrap().evidence;
        }
        (session.into_log().into_inner(), last)
    };
    let mains = LogInput::Power {
        on_mains: true,
        runtime_left_s: 0,
    };
    let (early, taken) = log(&[mains, LogInput::Node]);
    assert_eq!(taken, Evidence::Done("node".to_owned()));
    assert!(replay_log(&mut runtime(), &early).is_ok());
    let (late, refused) = log(&[step, LogInput::Node]);
    assert!(matches!(refused, Evidence::Refused(reason) if reason.contains("first cutoff")));
    let fault = replay_log(&mut runtime(), &late).unwrap_err();
    assert_eq!((fault.record, fault.reason.as_str()), (1, NODE_AFTER_START));
    let cut = recover_prefix(&late[..], late.len() as u64).expect_err("refused, not cut");
    assert_eq!(cut.reason, NODE_AFTER_START);
}

// REQ: OA-REG-131
#[test]
fn a_log_that_names_its_rules_and_a_node_replays_with_both_in_either_order() {
    // Derivation: the records of the rules (kind 57) and of the node (kind 58) are both of the start
    // of a log, after that of the entry records (kind 56), which a live log has first. In either
    // order the reader gives each back as itself, the replay publishes the
    // same states, and the node is shed on battery in both.
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let runtime =
        || new_runtime(centre_for(LoadVariant::Dense), profile_for(true), true).expect("runtime");
    let rules = LogInput::SessionRules { number: 1 };
    for start in [
        [rules.clone(), LogInput::Node],
        [LogInput::Node, rules.clone()],
    ] {
        let mut session = LoggedSession::new(runtime(), Vec::new(), 100_000, 1 << 30).unwrap();
        let mut inputs = vec![LogInput::Audit(AuditInput::EntryRule)];
        inputs.extend(start);
        inputs.push(LogInput::Power {
            on_mains: BATTERY.on_mains,
            runtime_left_s: BATTERY.runtime_left_s,
        });
        inputs.extend((1..=3).map(|second| LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: Stamp {
                wall_ms: i64::from(second) * 1_000,
                monotonic_ns: u64::from(second) * 1_000_000_000,
            },
        }));
        let live: Vec<Evidence> = inputs
            .iter()
            .map(|input| session.apply(input).unwrap().evidence)
            .collect();
        assert!(regional_frame_work(&session.runtime).node_shed());
        for done in ["node", "session rules 1"] {
            assert!(live.contains(&Evidence::Done(done.to_owned())), "{done}");
        }
        let log = session.into_log().into_inner();
        let mut reader =
            StreamReader::new(&log[..], &regional_adaptation_sha256(&runtime())).unwrap();
        for wanted in &inputs {
            assert_eq!(&reader.next_record().unwrap().unwrap().1, wanted);
        }
        assert!(reader.next_record().unwrap().is_none());
        let mut again = runtime();
        assert_eq!(replay_log(&mut again, &log).unwrap(), live);
        assert!(regional_frame_work(&again).node_shed());
    }
}
