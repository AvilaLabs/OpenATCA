//! The power plans of the simulator with the toy engine (row w5-13 part 2, OA-NOD-053 to
//! OA-NOD-055, docs/design/POWER_SHED.md): a node goes on battery and comes back, goes on battery
//! to the end of the run, or has late frames. The regional engine's plans are in `real_sim.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::store::frames;
use oa_node_check::machine::Bugs;
use oa_node_check::machine::{frame_compared, Alone, LaneKind, Notice, Phase, TAG_UNAUDITED};
use oa_node_check::sim::after_faults::{answers_wait_ms, live_lane_differences, live_marks};
use oa_node_check::sim::check::{check, nominal_ready_ms, trust_due_ms, REQUIRED_WINDOWS};
use oa_node_check::sim::plan::{Fault, Plan, POWER_LEFT_S, WHOLE_RUN};
use oa_node_check::sim::plan::{Flip, STOP_MS};
use oa_node_check::sim::run::{run_plan, run_seed, Outcome};
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::Scenario;

const NODE: usize = 1;

fn plan(faults: Vec<Fault>) -> Plan {
    Plan {
        seed: 21,
        members: 4,
        faults,
    }
}

fn run(plan: &Plan) -> Outcome {
    run_plan(plan, Bugs::none()).unwrap()
}

fn battery(from: u64, to: u64) -> Plan {
    plan(vec![Fault::Power {
        node: NODE,
        from,
        to,
    }])
}

/// The notices of a node, with their time.
fn notices_of(outcome: &Outcome, node: usize) -> Vec<(u64, Notice)> {
    outcome
        .record
        .notices
        .iter()
        .filter(|(_, n, _)| *n == node)
        .map(|(t, _, notice)| (*t, notice.clone()))
        .collect()
}

/// Whether any node other than `node` named it for a compute fault, said it equivocated, or voided it.
fn named_by_peers(outcome: &Outcome, node: usize) -> bool {
    outcome.record.notices.iter().any(|(_, by, notice)| {
        *by != node
            && matches!(
                notice,
                Notice::Compute { member, .. }
                    | Notice::Equivocation { member, .. }
                    | Notice::Voided { member, .. } if *member == node
            )
    })
}

fn first_window() -> u64 {
    ToyScenario { seed: 21, crowd: 0 }.first_window()
}

// REQ: OA-NOD-053
#[test]
fn the_plans_of_seeds_never_put_a_node_on_battery_or_make_its_frames_late() {
    // Derivation: the power faults are for plans made by hand and by the command line, so that
    // the traces of the seeds, and every pin and sweep made of them, are what they were. The
    // generator makes none for 4,000 seeds, and the plan of a fault prints it.
    for seed in 0..4_000 {
        let made = Plan::generate(seed);
        assert!(
            made.faults
                .iter()
                .all(|f| !matches!(f, Fault::Power { .. } | Fault::Late { .. })),
            "seed {seed}"
        );
    }
    let text = battery(30_000, 75_000).to_string();
    assert!(
        text.contains("battery n1 from 30000 ms to 75000 ms"),
        "{text}"
    );
    let text = battery(40_000, WHOLE_RUN).to_string();
    assert!(
        text.contains("battery n1 from 40000 ms for the whole run"),
        "{text}"
    );
    let late = plan(vec![Fault::Late {
        node: 2,
        from: 10_000,
        to: 20_000,
    }]);
    assert!(late
        .to_string()
        .contains("late frames n2 from 10000 ms to 20000 ms"));
}

// REQ: OA-NOD-054
#[test]
fn a_node_on_battery_for_a_stretch_sends_nothing_keeps_its_live_lane_and_adopts_what_it_skipped() {
    // Derivation: four members, node 1 on battery from 30 s to 75 s of the run, which is longer
    // than the 30 s the toy's nodes keep (6 windows). Every check passes (check (s) holds it to
    // the four things: it sends nothing, it adopts nothing while on battery, every window it
    // skipped is adopted and published within the heal bound after the return, the first
    // publications in the order of the windows). The live lane makes the same checkpoint of
    // every window as in the run with no fault, the others do not name it for a compute fault, an
    // equivocation or a summary (they see a silent member), and the notices are the node's own: it
    // says it is standalone at 30 s and not at 75 s.
    let (with, without) = (run(&battery(30_000, 75_000)), run(&plan(Vec::new())));
    assert!(with.failures.is_empty(), "{:?}", with.failures);
    assert!(without.failures.is_empty(), "{:?}", without.failures);
    assert!(with.record.battery_sends.is_empty());
    assert!(!live_marks(&with.record, NODE).is_empty());
    assert_eq!(
        live_lane_differences(&with.record, &without.record, NODE),
        Vec::<u64>::new()
    );
    assert!(!named_by_peers(&with, NODE));
    let said: Vec<(u64, Notice)> = notices_of(&with, NODE)
        .into_iter()
        .filter(|(_, n)| matches!(n, Notice::Standalone { .. } | Notice::Rejoined))
        .collect();
    assert_eq!(
        said,
        vec![
            (
                30_000,
                Notice::Standalone {
                    why: Alone::Battery {
                        runtime_left_s: POWER_LEFT_S
                    }
                }
            ),
            (75_000, Notice::Rejoined),
        ]
    );
    let (dropped, caught, _) = with.record.standalone[NODE];
    assert!(dropped > 100, "it took in {dropped} messages");
    assert!(caught >= 8, "it caught up {caught} windows");
    // Those ready by every clock before the return are the checks'; the node counts one or two
    // more, ready by its own clock and the feed's delay.
    assert!(
        caught >= with.stats.skipped_windows && caught <= with.stats.skipped_windows + 2,
        "{caught} caught up, {} skipped",
        with.stats.skipped_windows
    );
    // The node adopts nothing between the two times, and every window it adopted after the return
    // is the one it had left off at or later.
    let first = first_window();
    let during: Vec<u64> = (first..first + REQUIRED_WINDOWS)
        .filter(|w| {
            with.record
                .adopts
                .get(&(NODE, *w))
                .is_some_and(|t| *t > 30_000 && *t < 75_000)
        })
        .collect();
    assert!(during.is_empty(), "{during:?}");
    for node in 0..4 {
        assert!(
            with.record.next[node] >= first + REQUIRED_WINDOWS,
            "n{node}"
        );
    }
}

// REQ: OA-NOD-054
#[test]
fn a_node_on_battery_for_less_than_its_memory_heals_with_the_same_member_sets_as_the_others() {
    // Derivation: 20 s on battery is 4 windows, inside the 6 the toy keeps, so the peers still
    // hold their summaries and take the node's late ones as they take any that comes late
    // (check (i): the same member set and checkpoint of every window the nodes hold); no log
    // is read for it (no deep session), and nothing is named.
    let outcome = run(&battery(30_000, 50_000));
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.record.battery_sends.is_empty());
    assert!(!named_by_peers(&outcome, NODE));
    assert!(outcome.stats.skipped_windows >= 3);
}

// REQ: OA-NOD-054
#[test]
fn a_node_on_battery_to_the_end_of_the_run_is_a_silent_member_the_others_go_on_without() {
    // Derivation: node 1 goes on battery at 40 s and the host never returns. The other three
    // adopt every window within the bound for a member gone (check (h)), name nobody, and the
    // node sends nothing from 40 s and adopts nothing from then; its live lane is the fault-free
    // run's to the last window the end of the run had synced.
    let (with, without) = (run(&battery(40_000, WHOLE_RUN)), run(&plan(Vec::new())));
    assert!(with.failures.is_empty(), "{:?}", with.failures);
    assert!(with.record.battery_sends.is_empty());
    assert_eq!(
        live_lane_differences(&with.record, &without.record, NODE),
        Vec::<u64>::new()
    );
    assert!(!named_by_peers(&with, NODE));
    let first = first_window();
    for node in [0, 2, 3] {
        assert!(
            with.record.next[node] >= first + REQUIRED_WINDOWS,
            "n{node}"
        );
    }
    assert!(with.record.next[NODE] < without.record.next[NODE] - 10);
    assert_eq!(with.record.standalone[NODE].1, 0, "it never caught up");
    assert!(with.record.standalone[NODE].0 > 500);
    let standalone: Vec<_> = notices_of(&with, NODE)
        .into_iter()
        .filter(|(_, n)| matches!(n, Notice::Standalone { .. }))
        .collect();
    assert_eq!(standalone.len(), 1);
}

// REQ: OA-NOD-055
#[test]
fn late_frames_hold_the_comparison_step_for_a_tick_each_and_the_node_is_not_named() {
    // Derivation: node 1 is told every cutoff from 30 s to 60 s that its frame was late. Its
    // comparison lane takes no step while that goes on (it adopts no window from two ticks after
    // the first until the last), and takes the windows it held back at once afterwards; the link
    // stays open (it sends) and nobody names it; its live lane is the fault-free run's; every
    // check passes.
    let late = plan(vec![Fault::Late {
        node: NODE,
        from: 30_000,
        to: 60_000,
    }]);
    let (with, without) = (run(&late), run(&plan(Vec::new())));
    assert!(with.failures.is_empty(), "{:?}", with.failures);
    assert_eq!(
        live_lane_differences(&with.record, &without.record, NODE),
        Vec::<u64>::new()
    );
    assert!(!named_by_peers(&with, NODE));
    assert!(with.record.standalone[NODE].2 > 20, "steps held back");
    assert_eq!(
        with.record.standalone[NODE].0, 0,
        "late frames drop nothing"
    );
    let first = first_window();
    let during: Vec<u64> = (first..first + REQUIRED_WINDOWS)
        .filter(|w| {
            with.record
                .adopts
                .get(&(NODE, *w))
                .is_some_and(|t| *t > 32_100 && *t < 60_000)
        })
        .collect();
    assert!(during.is_empty(), "adopted while held: {during:?}");
    // The link stays open: it sends its live checkpoints and summaries all the while.
    assert!(with
        .record
        .published
        .iter()
        .any(|((node, lane, _), pubs)| *node == NODE
            && *lane == LaneKind::Live
            && pubs.iter().any(|p| p.time > 31_000 && p.time < 60_000)));
}

// REQ: OA-NOD-055
#[test]
fn a_seed_with_the_power_plan_off_is_the_run_it_was_and_the_battery_plan_changes_only_the_node() {
    // Derivation: seeds 0, 1 and 2 are pinned in `sim.rs`; with a power fault added to the same
    // seed the other nodes' checks still pass, and the same seed run twice gives the same trace.
    for seed in [0u64, 1, 2, 3] {
        let base = run_seed(seed, Bugs::none()).unwrap();
        let again = run_seed(seed, Bugs::none()).unwrap();
        assert_eq!(base.record.trace, again.record.trace);
        let plan = Plan::generate(seed);
        let spare = (0..plan.members).find(|n| {
            plan.faults.iter().all(|f| match f {
                Fault::Crash { node, .. }
                | Fault::MemoryFlip { node, .. }
                | Fault::Compute { node, .. }
                | Fault::Dead { node, .. }
                | Fault::Equivocate { node, .. }
                | Fault::FeedLoss { node, .. }
                | Fault::FeedDelay { node, .. }
                | Fault::SlowDisk { node, .. } => node != n,
                _ => true,
            }) && plan.liars() != vec![*n]
        });
        let Some(spare) = spare else { continue };
        let powered = plan.clone().with(Fault::Power {
            node: spare,
            from: 20_000,
            to: 45_000,
        });
        let outcome = run_plan(&powered, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "seed {seed}: {:?}",
            outcome.failures
        );
        assert_ne!(outcome.record.trace, base.record.trace);
    }
}

// REQ: OA-NOD-054
#[test]
fn a_node_that_is_down_when_mains_returns_still_adopts_what_it_skipped() {
    // Derivation: node 1 goes on battery at 30 s, crashes at 70 s and is down for 15 s, so mains
    // returns at 75 s while nothing runs to be told. Started again on mains it rejoins: it says
    // it is on mains, and every check passes, check (s) among them.
    let mut plan = battery(30_000, 75_000);
    plan.faults.push(Fault::Crash {
        node: NODE,
        at: 70_000,
        down_ms: 15_000,
        keep_permille: 1_000,
        torn: false,
        flip: Flip::None,
        salt: 0,
    });
    let outcome = run(&plan);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.record.battery_sends.is_empty());
    assert!(notices_of(&outcome, NODE)
        .iter()
        .any(|(t, n)| *t >= 85_000 && *n == Notice::Rejoined));
    assert!(outcome.record.next[NODE] >= first_window() + REQUIRED_WINDOWS);
}

// REQ: OA-NOD-054
#[test]
fn a_skipped_window_that_is_never_adopted_or_adopted_late_fails_a_check() {
    // Derivation: the checks on a record that is made wrong by hand. In a network of two whose
    // other member is dead, checks (g) and (h) have no two healthy nodes to hold, so it is check
    // (s) that fails when a window skipped on battery is never adopted, and when it is adopted
    // after the heal bound. In the network of four, checks (g) and (s) both fail for the one
    // never adopted. A window that was long overdue when mains was lost is not excused by the
    // battery: adopted past the bound of check (g), it fails it.
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    let first = first_window();
    let skipped = (first..first + REQUIRED_WINDOWS)
        .find(|w| nominal_ready_ms(first, *w) >= 40_000)
        .unwrap();
    let failed = |plan: &Plan, record: &_| -> String {
        check(&scenario, plan, record)
            .0
            .iter()
            .map(|f| f.check)
            .collect()
    };

    let mut alone = plan(vec![
        Fault::Dead { node: 0, at: 5_000 },
        Fault::Power {
            node: NODE,
            from: 30_000,
            to: 75_000,
        },
    ]);
    alone.members = 2;
    let mut outcome = run(&alone);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    outcome.record.adopts.insert((NODE, skipped), 900_000);
    let late = failed(&alone, &outcome.record);
    assert!(late.contains('s') && !late.contains('g'), "{late}");
    outcome.record.adopts.remove(&(NODE, skipped));
    let never = failed(&alone, &outcome.record);
    assert!(never.contains('s') && !never.contains('g'), "{never}");

    let full = battery(30_000, 75_000);
    let mut outcome = run(&full);
    outcome.record.adopts.remove(&(NODE, skipped));
    let never = failed(&full, &outcome.record);
    assert!(never.contains('s') && never.contains('g'), "{never}");

    let full = battery(60_000, 75_000);
    let mut outcome = run(&full);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    outcome
        .record
        .adopts
        .insert((NODE, first), STOP_MS + 90_000);
    let overdue = failed(&full, &outcome.record);
    assert!(overdue.contains('g'), "{overdue}");
}

// REQ: OA-NOD-054
#[test]
fn a_message_a_node_drops_on_battery_is_not_one_it_was_given() {
    // Derivation: node 1 is on battery from 30 s to 75 s and drops what its peers send. The
    // simulator's record of what each node was handed, which checks (b) and (e) hold a node to,
    // names node 1 for nothing that came in the span (the last delivery of the step before
    // apart), and does outside it.
    let outcome = run(&battery(30_000, 75_000));
    let to_node: Vec<u64> = outcome
        .record
        .received
        .values()
        .flatten()
        .filter(|(to, _, _, _)| *to == NODE)
        .map(|(_, _, _, t)| *t)
        .collect();
    assert!(to_node.iter().any(|t| *t < 30_000));
    assert!(to_node.iter().any(|t| *t > 75_000));
    let inside: Vec<&u64> = to_node
        .iter()
        .filter(|t| **t > 30_000 && **t < 75_000)
        .collect();
    assert!(inside.is_empty(), "{inside:?}");
}

// REQ: OA-NOD-054
#[test]
fn windows_held_by_late_frames_must_all_be_adopted_within_the_bound_and_overdue_ones_not_excused() {
    // Derivation: with member 0 dead, late frames at node 1 for 30 s leave it behind for longer
    // than check (h) allows; the run passes, the time held being excused. On the record made
    // wrong: a held window never adopted, or adopted after the heal bound, fails check (s); a
    // window long overdue before the late frames began, adopted late, fails check (g) or (h).
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    let first = first_window();
    let late = plan(vec![
        Fault::Dead { node: 0, at: 5_000 },
        Fault::Late {
            node: NODE,
            from: 70_000,
            to: 110_000,
        },
    ]);
    let outcome = run(&late);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let held = (first..first + REQUIRED_WINDOWS)
        .find(|w| nominal_ready_ms(first, *w) >= 75_000)
        .unwrap();
    let failed = |change: &dyn Fn(&mut oa_node_check::sim::world::Record)| -> String {
        let mut outcome = run(&late);
        change(&mut outcome.record);
        check(&scenario, &late, &outcome.record)
            .0
            .iter()
            .map(|f| f.check)
            .collect()
    };
    let never = failed(&|record| {
        record.adopts.remove(&(NODE, held));
    });
    assert!(never.contains('s'), "{never}");
    let too_late = failed(&|record| {
        record.adopts.insert((NODE, held), 900_000);
    });
    assert!(too_late.contains('s'), "{too_late}");
    let overdue = failed(&|record| {
        record.adopts.insert((NODE, first), STOP_MS + 90_000);
    });
    assert!(overdue.contains('g') || overdue.contains('h'), "{overdue}");
}

// REQ: OA-NOD-054
#[test]
fn a_node_that_crashes_while_catching_up_still_adopts_what_it_skipped_in_order() {
    // Derivation: node 1 returns to mains at 75 s and crashes at 78 s, while it is catching up,
    // for 3 s. Started again it goes on: every check passes.
    let mut plan = battery(30_000, 75_000);
    plan.faults.push(Fault::Crash {
        node: NODE,
        at: 78_000,
        down_ms: 3_000,
        keep_permille: 1_000,
        torn: false,
        flip: Flip::None,
        salt: 0,
    });
    let outcome = run(&plan);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.record.next[NODE] >= first_window() + REQUIRED_WINDOWS);
}

// REQ: OA-NOD-051
#[test]
fn a_node_restarted_after_a_return_publishes_the_skipped_windows_in_order() {
    // Derivation: seed 29 with node 1 on battery from 30 s to 75 s, crashing at 78 s while it
    // catches up and restarted 3 s later. A checkpoint marked before the stop and not sent goes
    // out at the start, before those of later windows: check (s) holds the order.
    let mut plan = Plan::generate(29).with(Fault::Power {
        node: NODE,
        from: 30_000,
        to: 75_000,
    });
    plan.faults.push(Fault::Crash {
        node: NODE,
        at: 78_000,
        down_ms: 3_000,
        keep_permille: 1_000,
        torn: false,
        flip: Flip::None,
        salt: 0,
    });
    let outcome = run(&plan);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    // It was still catching up when it crashed, and began again.
    let notices = outcome.record.notices.iter();
    let of_node = notices.filter(|(at, node, _)| *node == NODE && *at <= 81_000);
    let said: Vec<_> = of_node.map(|(at, _, notice)| (*at, notice)).collect();
    let begun = said
        .iter()
        .filter(|(_, n)| matches!(n, Notice::CatchingUp { .. }));
    assert_eq!(
        begun.map(|(at, _)| *at).collect::<Vec<_>>(),
        [75_000, 81_000]
    );
    assert!(said.iter().all(|(_, n)| **n != Notice::CaughtUp));
}

// REQ: OA-NOD-051
#[test]
fn catching_up_keeps_to_the_replay_rate_so_that_current_windows_are_not_held_back() {
    // Derivation: seeds 142 and 153 with node 0 on battery from 20 s to 110 s. A replay goes on
    // while it catches up, and check (o) holds the windows that become ready meanwhile to
    // `PROMPT_MS` past the time they could be adopted. The node asks for the reports of the
    // skipped windows ahead, so that a round trip for each does not slow the catch-up.
    for seed in [142u64, 153] {
        let plan = Plan::generate(seed).with(Fault::Power {
            node: 0,
            from: 20_000,
            to: 110_000,
        });
        let outcome = run(&plan);
        assert!(
            outcome.failures.is_empty(),
            "{seed}: {:?}",
            outcome.failures
        );
        let notices = outcome.record.notices.iter();
        let said: Vec<_> = notices.filter(|(_, node, _)| *node == 0).collect();
        let up = |n: &Notice| matches!(n, Notice::CatchUp { .. });
        let first = said.iter().position(|(_, _, n)| up(n)).unwrap();
        let last = said.iter().rposition(|(_, _, n)| up(n)).unwrap();
        let replays = said[first..last]
            .iter()
            .filter(|(_, _, n)| matches!(n, Notice::Replay { .. }));
        assert!(replays.count() > 0, "{seed}: no replay while it caught up");
    }
}

// REQ: OA-NOD-054
#[test]
fn a_window_queued_behind_a_catch_up_is_held_to_prompt_adoption_from_the_end_of_the_catch_up() {
    // Derivation: seed 72 with node 1 on battery from 30 s to 75 s, where a replay goes on in the
    // second lane when window 13 is due. Window 13 is ready after the return. On the
    // record changed: the last skipped window adopted 20 s after window 13 was ready and window
    // 13 3 s after that passes check (o), which counts from the end of the catch-up; window 13
    // adopted more than 4 s after the last skipped one fails it; and a skipped window adopted
    // past the heal bound fails check (s).
    let scenario = ToyScenario { seed: 72, crowd: 0 };
    let first = scenario.first_window();
    let plan = Plan::generate(72).with(Fault::Power {
        node: NODE,
        from: 30_000,
        to: 75_000,
    });
    let outcome = run(&plan);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let adopted = |w: u64| outcome.record.adopts[&(NODE, w)];
    let current = first + 13;
    let skipped = (first..current)
        .rfind(|w| nominal_ready_ms(first, *w) < 75_000)
        .unwrap();
    let ready = nominal_ready_ms(first, current);
    assert!(ready > 75_000);
    let changed = |times: &[(u64, u64)]| -> String {
        let mut again = run(&plan);
        for (window, time) in times {
            again.record.adopts.insert((NODE, *window), *time);
        }
        check(&scenario, &plan, &again.record)
            .0
            .iter()
            .map(|f| f.check)
            .collect()
    };
    let behind = changed(&[(skipped, ready + 20_000), (current, ready + 23_000)]);
    assert!(!behind.contains('o'), "{behind}");
    let alone = changed(&[(current, adopted(skipped).max(ready) + 4_001)]);
    assert!(alone.contains('o'), "{alone}");
    let endless = changed(&[(skipped, 900_000)]);
    assert!(endless.contains('s'), "{endless}");
}

/// A run long enough for a backlog past the 64 windows the lane holds, with the production
/// memory of 64 windows.
fn long(seed: u64, faults: &[Fault]) -> Outcome {
    let memory = Fault::Memory {
        keep: 64,
        run_ms: 640_000,
    };
    run(&faults
        .iter()
        .fold(Plan::generate(seed).with(memory), |plan, f| plan.with(*f)))
}

/// A crash of the node at `at`, down 3 s with its writes kept.
fn crash(node: usize, at: u64) -> Fault {
    Fault::Crash {
        node,
        at,
        down_ms: 3_000,
        keep_permille: 1_000,
        torn: false,
        flip: Flip::None,
        salt: 0,
    }
}

fn assert_long_passes(faults: &[Fault]) {
    for extra in [None, Some(crash(NODE, 465_000)), Some(crash(NODE, 200_000))] {
        let all: Vec<Fault> = faults.iter().copied().chain(extra).collect();
        let outcome = long(1, &all);
        assert!(
            outcome.failures.is_empty(),
            "{extra:?}: {:?}",
            outcome.failures
        );
    }
}

fn away(node: usize) -> Fault {
    Fault::Power {
        node,
        from: 30_000,
        to: 450_000,
    }
}

// REQ: OA-NOD-056
#[test]
fn one_node_on_battery_past_the_lane_s_windows_passes_every_check_and_after_a_restart() {
    assert_long_passes(&[away(NODE)]);
}

// REQ: OA-NOD-056
#[test]
fn a_whole_network_on_battery_past_the_lane_s_windows_passes_every_check() {
    // Derivation: every node skips the same 84 windows, so only what each reads back from its own
    // log can be compared.
    assert_long_passes(&[away(0), away(1), away(2)]);
}

// REQ: OA-NOD-056
#[test]
fn late_frames_that_hold_a_node_past_the_lane_s_windows_pass_every_check() {
    assert_long_passes(&[Fault::Late {
        node: NODE,
        from: 30_000,
        to: 450_000,
    }]);
}

// REQ: OA-NOD-059
#[test]
fn power_lost_again_during_the_catch_up_passes_every_check() {
    let second = Fault::Power {
        node: NODE,
        from: 455_000,
        to: 480_000,
    };
    let outcome = long(1, &[away(NODE), second]);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

/// The last record of a node's log of what it owes an audit: whether it says that windows are
/// being skipped, and with how many peers it says an audit is owed.
fn owed_audits(outcome: &Outcome, node: usize) -> Option<(u8, u8)> {
    frames(&outcome.record.disks[node].0)
        .0
        .into_iter()
        .rfind(|payload| payload.first() == Some(&TAG_UNAUDITED))
        .map(|payload| (payload[1], payload[10]))
}

fn on_battery(from: u64, to: u64) -> Fault {
    Fault::Power {
        node: NODE,
        from,
        to,
    }
}

// REQ: OA-NOD-059
#[test]
fn every_window_skipped_is_audited_after_two_losses_and_a_restart_and_the_log_then_owes_none() {
    // Derivation: node 1 keeps 6 windows and is on battery from 30 s to 90 s and, before the
    // catch-up of the 12 windows is over, from 94 s to 120 s; it crashes 3 s after, and in a second
    // run after it has caught up and before its audits are made. Check (s) asks of every
    // window skipped that each of the three peers gave its checkpoint of it or was audited with. At the end the log
    // owes none. With the audits of the first block left out of the record the check fails.
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    for at in [123_000, 140_000] {
        let memory = Fault::Memory {
            keep: 6,
            run_ms: 480_000,
        };
        let plan = plan(vec![
            memory,
            on_battery(30_000, 90_000),
            on_battery(94_000, 120_000),
            crash(NODE, at),
        ]);
        let mut outcome = run(&plan);
        assert!(outcome.failures.is_empty(), "{at}: {:?}", outcome.failures);
        assert!(outcome.stats.skipped_audited >= 3 * 12);
        assert_eq!(owed_audits(&outcome, NODE), Some((0, 0)), "{at}");
        let skipped = (30_000 / 5_000) / 6;
        outcome.record.notices.retain(|(_, node, notice)| {
            *node != NODE || !matches!(notice, Notice::Audit { first, .. } if *first <= skipped)
        });
        let without: String = check(&scenario, &plan, &outcome.record)
            .0
            .iter()
            .map(|f| f.check)
            .collect();
        assert!(without.contains('s'), "{without}");
    }
}

// REQ: OA-NOD-054
#[test]
fn every_window_a_node_adopts_counts_to_the_most_at_once_and_in_a_tick_the_newest_too() {
    // Derivation: the simulator counts, by itself, what each node adopts for one event, in a run
    // with no power fault too: 1 or 2 in the fault-free run. It counts what a node adopts from one of
    // its ticks to the next from the time the plan first has it shed work, so not at all in that
    // run, and 1 or 2 at node 1 when it was on battery. One more than the toy's rate of 2, in
    // either count, fails check (s).
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    let quiet = plan(Vec::new());
    let mut outcome = run(&quiet);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.record.adopted_at_once.len(), 4);
    for (windows, _) in &outcome.record.adopted_at_once {
        assert!((1..=2).contains(windows), "{windows}");
    }
    assert!(outcome.record.adopted_in_tick.iter().all(|m| m.0 == 0));
    outcome.record.adopted_at_once[2] = (3, 100_000);
    let failed = check(&scenario, &quiet, &outcome.record).0;
    assert!(failed.iter().any(|f| f.check == 's'), "{failed:?}");

    let away = battery(30_000, 75_000);
    let mut outcome = run(&away);
    assert_eq!(outcome.record.adopted_in_tick[NODE].0, 2);
    assert_eq!(outcome.record.adopted_in_tick[0].0, 0);
    outcome.record.adopted_in_tick[NODE] = (3, 80_000);
    let failed = check(&scenario, &away, &outcome.record).0;
    assert!(failed.iter().any(|f| f.check == 's'), "{failed:?}");
}

// REQ: OA-NOD-056
#[test]
fn a_node_whose_clock_is_behind_reads_back_what_its_lane_would_have_taken() {
    // Derivation: node 1's clock is 5.5 s behind, so part of its reports are more than 5 s ahead of
    // their cutoff and its lane leaves them out, and it is on battery for longer than the lane
    // holds windows. Check (t) works out from the log which reports count and fails on one too
    // many in a summary as on one too few.
    let behind = Fault::Clock {
        node: NODE,
        skew_ms: -5_500,
        drift_ppm: 0,
    };
    let memory = Fault::Memory {
        keep: 64,
        run_ms: 640_000,
    };
    let outcome = run(&plan(vec![memory, behind, on_battery(30_000, 450_000)]));
    let failed: Vec<_> = outcome.failures.iter().filter(|f| f.check == 't').collect();
    assert!(failed.is_empty(), "{failed:?}");
    assert!(outcome.stats.skipped_windows > 64);
}

// REQ: OA-NOD-059
#[test]
fn a_node_on_battery_for_two_hours_and_again_while_it_catches_up_passes_every_check() {
    // Derivation: a run of 4.5 hours with the memory of a node in service, 64 windows. Node 1 is on
    // battery from 10 minutes to 2 h 10 min and skips 1,440 windows, which take it 12 minutes at the
    // toy's rate; in those come 146 more, and mains is lost again while it adopts them, for
    // about 11 minutes; it crashes 100 s after the return, for a minute. Every check passes, every
    // window skipped is audited with each peer, and the log then owes no audit. The peers' answers
    // take more than their buckets of answered bytes hold, and check (s) allows what that costs
    // (`answers_wait_ms`): with every audit of node 1 said at the end of the run instead it fails.
    // Most of what node 1 reads of its log is claims for the audits, 21 MB, and check (p) puts them
    // against what the audits allow: had it read as much for its sessions, or for no audit, the check
    // would fail.
    let memory = Fault::Memory {
        keep: 64,
        run_ms: 16_200_000,
    };
    let down = Fault::Crash {
        node: NODE,
        at: 9_300_000,
        down_ms: 60_000,
        keep_permille: 1_000,
        torn: false,
        flip: Flip::None,
        salt: 0,
    };
    let plan = plan(vec![
        memory,
        on_battery(600_000, 7_800_000),
        on_battery(8_560_000, 9_200_000),
        down,
    ]);
    let mut outcome = run(&plan);
    let failures = &outcome.failures;
    let shown: Vec<_> = failures.iter().take(3).collect();
    assert!(shown.is_empty(), "{}: {shown:?}", failures.len());
    assert!(outcome.stats.skipped_windows > 1_500);
    assert!(outcome.stats.skipped_audited >= 3 * 1_500);
    assert_eq!(owed_audits(&outcome, NODE), Some((0, 0)));
    for (time, node, notice) in &mut outcome.record.notices {
        if *node == NODE && matches!(notice, Notice::Audit { .. }) {
            *time = 16_200_000;
        }
    }
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    let fails = |outcome: &Outcome, name: char, of: &str| {
        let found = check(&scenario, &plan, &outcome.record).0;
        found.iter().any(|f| f.check == name && f.text.contains(of))
    };
    assert!(fails(&outcome, 's', ""));
    assert!(!fails(&outcome, 'p', ""));
    let due = std::mem::take(&mut outcome.record.claims_due);
    assert!(fails(&outcome, 'p', "bytes of claims"));
    outcome.record.claims_due = due;
    outcome.record.audit[NODE].read_bytes = 0;
    assert!(fails(&outcome, 'p', "bytes of its log in"));
}

/// The kinds of faults that keep two nodes from comparing, joined two and two, in a network of four
/// that keeps 6 windows, over 480 s.
fn joined() -> Vec<(&'static str, Vec<Fault>)> {
    let cut = |from, to| Fault::Partition { side: 2, from, to };
    let late = |from, to| Fault::Late {
        node: NODE,
        from,
        to,
    };
    let other = |from, to| Fault::Power { node: 2, from, to };
    vec![
        (
            "a link cut 55 s before a short loss",
            vec![cut(25_000, 90_000), on_battery(80_000, 90_000)],
        ),
        (
            "a link cut 20 s before a long loss",
            vec![cut(60_000, 100_000), on_battery(80_000, 160_000)],
        ),
        (
            "a link cut from before the return to after the catch-up",
            vec![on_battery(60_000, 120_000), cut(110_000, 190_000)],
        ),
        (
            "a loss, then late frames in the catch-up",
            vec![on_battery(60_000, 120_000), late(123_000, 230_000)],
        ),
        (
            "late frames past what the node takes in, then a loss",
            vec![late(60_000, 160_000), on_battery(162_000, 180_000)],
        ),
        (
            "both nodes on battery at once",
            vec![on_battery(60_000, 130_000), other(60_000, 130_000)],
        ),
        (
            "both nodes on battery, one after the other",
            vec![on_battery(60_000, 130_000), other(100_000, 190_000)],
        ),
        (
            "both nodes on battery, one of them twice",
            vec![
                on_battery(60_000, 110_000),
                other(80_000, 120_000),
                on_battery(114_000, 150_000),
            ],
        ),
    ]
}

// REQ: OA-NOD-059
#[test]
fn faults_joined_leave_no_window_not_compared_and_not_owed() {
    // Derivation: check (u) works out from the messages which window was compared with whom, and
    // every check passes with each pair of faults, without a crash and with one of node 1 in the
    // middle and near the end. Most was compared, and two windows or more audited with each peer;
    // and once the faults are over for minutes nothing is owed at a node that says it caught up.
    // With what node 1 was given by node 2 left out of the record the check fails.
    for (what, faults) in joined() {
        for at in [None, Some(127_000), Some(240_000)] {
            let memory = Fault::Memory {
                keep: 6,
                run_ms: 480_000,
            };
            let extra = at.map(|at| crash(NODE, at));
            let plan = plan(
                [memory]
                    .into_iter()
                    .chain(faults.clone())
                    .chain(extra)
                    .collect(),
            );
            let mut outcome = run(&plan);
            assert!(
                outcome.failures.is_empty(),
                "{what}, {at:?}: {:?}",
                outcome.failures
            );
            let [compared, audited, _, _] = outcome.stats.standing;
            assert!(
                compared > 500 && audited >= 6,
                "{what}: {compared} {audited}"
            );
            let last = notices_of(&outcome, NODE)
                .into_iter()
                .rev()
                .find(|(_, n)| matches!(n, Notice::CaughtUp | Notice::Owed { .. }));
            assert!(
                matches!(last, Some((_, Notice::CaughtUp))),
                "{what}, {at:?}: {last:?}"
            );
            assert!(outcome.record.owed[NODE].is_empty(), "{what}, {at:?}");
            outcome
                .record
                .given
                .retain(|(node, peer, ..), _| (*node, *peer) != (NODE, 2));
            let scenario = ToyScenario { seed: 21, crowd: 0 };
            let without: String = check(&scenario, &plan, &outcome.record)
                .0
                .iter()
                .map(|f| f.check)
                .collect();
            assert!(without.contains('u'), "{what}: {without}");
        }
    }
}

// REQ: OA-NOD-059
#[test]
fn a_claim_the_log_holds_twice_is_not_lost_with_its_second_copy() {
    // Derivation: node 0 of seed 2081 holds member 3's checkpoints of the windows 4 and 5 (from the
    // first) when they leave its memory, is given them again after that, writes them again, and
    // crashes at 80 s before that write is synced. The first copy is on its disk, so it compared
    // the two and owes nothing. Check (u) once took the claims for lost and failed the seed.
    let outcome = run_seed(2_081, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let disk = frames(&outcome.record.disks[0].0).0;
    for window in [first_window() + 4, first_window() + 5] {
        let on_disk = disk
            .iter()
            .filter_map(|payload| frame_compared(payload))
            .any(|(member, w, _)| (member, w) == (3, window));
        assert!(on_disk, "{window}");
        let held = outcome
            .record
            .given
            .iter()
            .any(|((node, peer, w, _), spans)| {
                (*node, *peer, *w) == (0, 3, window)
                    && spans.iter().any(|(_, until)| *until == u64::MAX)
            });
        assert!(held, "{window}");
    }
}

// REQ: OA-NOD-057
#[test]
fn a_node_that_says_it_caught_up_while_a_window_is_owed_or_a_peer_is_gone_fails_a_check() {
    // Derivation: node 1 is back from battery at 90 s and node 2 is dead from 40 s on. The run
    // passes: node 1 owes node 2 audits and says so. The same record with a notice at 400 s that it
    // caught up fails check (u), since node 2 was not heard and what it did not give is not audited.
    let dead = Fault::Dead {
        node: 2,
        at: 40_000,
    };
    let memory = Fault::Memory {
        keep: 6,
        run_ms: 480_000,
    };
    let plan = plan(vec![memory, on_battery(60_000, 90_000), dead]);
    let mut outcome = run(&plan);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(!notices_of(&outcome, NODE)
        .iter()
        .any(|(_, n)| *n == Notice::CaughtUp));
    assert!(matches!(
        notices_of(&outcome, NODE).iter().rev().find(|(_, n)| matches!(n, Notice::Owed { .. })),
        Some((_, Notice::Owed { missing, audits, .. })) if missing == &[2] && audits.iter().all(|a| a.peer == 2) && audits.len() == 1
    ));
    let said = (400_000, NODE, Notice::CaughtUp);
    outcome.record.notices.push(said);
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    let failed = check(&scenario, &plan, &outcome.record).0;
    assert!(
        failed.len() >= 3 && failed.iter().all(|f| f.check == 'u'),
        "{failed:?}"
    );
}

// REQ: OA-NOD-054
#[test]
fn check_s_allows_an_audit_only_the_wait_for_bytes_a_full_bucket_does_not_pay() {
    // Derivation: a bucket holds 1,048,576 bytes and earns 2,048 a tick of 1 s. 22 blocks of
    // 47,662 bytes fit in it, so nothing is allowed. A 23rd of 47,662 takes the total to 1,096,226,
    // 47,650 more than it holds: 24 ticks, two times that for waits that double, and 80 + 10 + 3
    // ticks once. A 24th of the same: 95,312 more, 47 ticks, and 93 ticks for each of the two.
    let block = 47_662;
    assert_eq!(answers_wait_ms(&[]), 0);
    assert_eq!(answers_wait_ms(&[block; 22]), 0);
    assert_eq!(answers_wait_ms(&[block; 23]), (2 * 24 + 93) * 1_000);
    assert_eq!(answers_wait_ms(&[block; 24]), (2 * 47 + 2 * 93) * 1_000);
}

// REQ: OA-NOD-054
#[test]
fn a_naming_is_due_from_the_end_of_a_power_fault_that_outlasts_the_other_faults() {
    // Derivation: seed 5 has a node that computes wrong. With node 1 held by late frames to
    // 450 s no more than half of the members have adopted the windows it differs in until then,
    // so check (b) counts its 60 s from the end of the hold, and the run passes. The same record
    // with the namings put 61 s after the hold ended fails it.
    let late = Fault::Late {
        node: NODE,
        from: 30_000,
        to: 450_000,
    };
    let mut outcome = long(5, &[late]);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let mut named = 0;
    for (time, _, notice) in &mut outcome.record.notices {
        if matches!(
            notice,
            Notice::Compute {
                lane: LaneKind::Compare,
                ..
            }
        ) {
            *time = 511_000;
            named += 1;
        }
    }
    assert!(named > 0);
    let scenario = ToyScenario { seed: 5, crowd: 0 };
    let again: String = check(&scenario, &outcome.plan, &outcome.record)
        .0
        .iter()
        .map(|f| f.check)
        .collect();
    assert!(again.contains('b'), "{again}");
}

/// The record without the word of the node that it is trusted.
fn never_trusted(outcome: &Outcome, node: usize) -> oa_node_check::sim::world::Record {
    let trusted =
        |n: &usize, notice: &Notice| *n == node && *notice == Notice::Phase(Phase::Trusted);
    let mut record = outcome.record.clone();
    let said = record.notices.iter();
    assert!(said.clone().any(|(_, n, notice)| trusted(n, notice)));
    record.notices.retain(|(_, n, notice)| !trusted(n, notice));
    record
}

// REQ: OA-NOD-020
#[test]
fn a_restarted_node_held_by_battery_or_late_frames_is_due_its_trust_after_its_catch_up() {
    // Derivation: node 1 crashes at 20 s and is back at 23 s. With nothing more it is due its trust
    // `TRUST_MS` (80 s) later, at 103 s. On battery from 40 to 60 s its lane takes no step; the last
    // window ready before 60 s is the 9th (at 55 s), it is adopted after 60 s and inside the bound of
    // check (s), 60 s and 7 s more (13 windows at 2 a tick), and the node is due 80 s after that
    // adoption: between 140 and 207 s, before the end of the feed (220 s). It is trusted in the run,
    // and the same record without its word that it is trusted fails the check: a node that never
    // comes back to being trusted is still found. With late frames from 63 to 170 s as well it is due
    // 80 s after it has adopted the last window ready before their end, so after 250 s, past the end
    // of the feed, and the record without its word passes check (f). On battery to the
    // end of the run it is never due.
    let held = |to| Fault::Power {
        node: NODE,
        from: 40_000,
        to,
    };
    let late = Fault::Late {
        node: NODE,
        from: 63_000,
        to: 170_000,
    };
    let scenario = ToyScenario { seed: 21, crowd: 0 };
    let rate = (scenario.first_window(), 2);
    let never = |f: &oa_node_check::sim::check::Failure| {
        f.check == 'f' && f.text.contains("was not trusted by the end")
    };
    let short = plan(vec![crash(NODE, 20_000), held(60_000)]);
    let outcome = run(&short);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let restarts = &outcome.record.restarts;
    let restarted = restarts.iter().find(|(n, _)| *n == NODE).unwrap().1;
    assert!((23_000..24_000).contains(&restarted), "{restarts:?}");
    assert_eq!(
        trust_due_ms(&plan(Vec::new()), &outcome.record, rate, (NODE, restarted)),
        Some(restarted + 80_000)
    );
    let adopted = outcome.record.adopts[&(NODE, first_window() + 8)];
    assert!((60_000..=127_000).contains(&adopted), "{adopted}");
    let due = trust_due_ms(&short, &outcome.record, rate, (NODE, restarted));
    assert_eq!(due, Some(adopted + 80_000));
    let (failures, _) = check(&scenario, &short, &never_trusted(&outcome, NODE));
    assert!(failures.iter().any(never), "{failures:?}");

    let long = plan(vec![crash(NODE, 20_000), held(60_000), late]);
    let outcome = run(&long);
    let due = trust_due_ms(&long, &outcome.record, rate, (NODE, restarted));
    assert!(due.is_some_and(|due| due >= 250_000), "{due:?}");
    let mut record = outcome.record.clone();
    record
        .notices
        .retain(|(_, n, notice)| *n != NODE || *notice != Notice::Phase(Phase::Trusted));
    let (failures, _) = check(&scenario, &long, &record);
    assert!(!failures.iter().any(never), "{failures:?}");

    let alone = plan(vec![crash(NODE, 20_000), held(WHOLE_RUN)]);
    let due = trust_due_ms(&alone, &outcome.record, rate, (NODE, restarted));
    assert_eq!(due, None);
}
