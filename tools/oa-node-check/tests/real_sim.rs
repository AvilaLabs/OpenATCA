//! The plans of the seeded simulation run with the regional engine (docs/NODE_NETWORK.md sections
//! 6c and 11), on the committed excerpt: what each fault makes the nodes name, void and say, with
//! the real engine's reports, memory and cost. The toy plans of `sim.rs` say the same of the
//! protocol alone; these say that the engine does not change it.
//!
//! The excerpt is read once per test binary, from `OPENATCA_DATA`, and each run takes about 30 s
//! in the debug build: a plan of four nodes is fed 220 cutoffs of 5 windows each. The tests that
//! count what the engines refused (the counts are those of the engines a scenario made) make a
//! scenario of their own.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use oa_node_check::excerpt;
use oa_node_check::machine::{summary_budget, Bug, Bugs, Engine, Notice, ABSENT_NS};
use oa_node_check::sim::after_faults::{live_lane_differences, live_marks};
use oa_node_check::sim::check::{check, CUT_OFF_LAG_MS, PROMPT_MS, REQUIRED_WINDOWS};
use oa_node_check::sim::plan::{Fault, Flip, Plan, Scope, Target, WHOLE_RUN};
use oa_node_check::sim::real::{RealEngine, RealScenario};
use oa_node_check::sim::run::{run_real, Outcome};
use oa_node_check::sim::world::{Record, Scenario};
use std::sync::{Mutex, OnceLock};

fn fresh() -> &'static RealScenario {
    let mut inputs = common::inputs().clone();
    excerpt::without_the_machine(&mut inputs);
    Box::leak(Box::new(RealScenario::new(inputs).unwrap()))
}

/// The scenario most plans run on.
fn scenario() -> &'static RealScenario {
    static SCENARIO: OnceLock<&'static RealScenario> = OnceLock::new();
    SCENARIO.get_or_init(fresh)
}

/// One run at a time: a world of four nodes holds about 2.6 GB.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn run(plan: &Plan, bugs: Bugs) -> Outcome {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    run_real(scenario(), plan, bugs).unwrap()
}

fn plan(members: usize, faults: Vec<Fault>) -> Plan {
    Plan {
        seed: 77,
        members,
        faults,
    }
}

/// The run of four members with no fault, on a scenario of its own, and that scenario.
fn quiet() -> &'static (Outcome, &'static RealScenario) {
    static QUIET: OnceLock<(Outcome, &'static RealScenario)> = OnceLock::new();
    QUIET.get_or_init(|| {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let own = fresh();
        (
            run_real(own, &plan(4, Vec::new()), Bugs::none()).unwrap(),
            own,
        )
    })
}

fn letters(outcome: &Outcome) -> Vec<char> {
    let mut letters: Vec<char> = outcome.failures.iter().map(|f| f.check).collect();
    letters.sort_unstable();
    letters.dedup();
    letters
}

/// What the nodes said, by the kind of notice, for an assertion's message.
fn said(outcome: &Outcome) -> String {
    let mut kinds: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for (_, node, notice) in &outcome.record.notices {
        let name = format!("{notice:?}");
        let name = name.split([' ', '(', '{']).next().unwrap_or_default();
        *kinds.entry(format!("n{node} {name}")).or_default() += 1;
    }
    format!("{kinds:?}")
}

fn named_at(outcome: &Outcome, node: usize, member: usize) -> Option<u64> {
    outcome
        .record
        .notices
        .iter()
        .find(|(_, n, notice)| {
            *n == node && matches!(notice, Notice::Compute { member: m, .. } if *m == member)
        })
        .map(|(t, _, _)| *t)
}

fn voided_by_healthy(outcome: &Outcome, member: usize) -> usize {
    outcome
        .record
        .notices
        .iter()
        .filter(|(_, node, n)| {
            *node != member && matches!(n, Notice::Voided { member: m, .. } if *m == member)
        })
        .map(|(_, node, _)| *node)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

fn windows_void_of(outcome: &Outcome, node: usize, member: usize) -> Vec<u64> {
    let first = scenario().first_window();
    let mut windows: Vec<u64> = outcome
        .record
        .notices
        .iter()
        .filter(|(_, n, _)| *n == node)
        .filter_map(|(_, _, notice)| match notice {
            Notice::Voided { member: m, window } if *m == member => Some(window - first),
            _ => None,
        })
        .collect();
    windows.sort_unstable();
    windows
}

// REQ: OA-NOD-034
#[test]
fn with_no_fault_every_node_adopts_every_window_and_nothing_is_named_voided_or_refused() {
    // Derivation: four members, the same feed, no loss and clocks within the whole second the
    // engine stamps a cutoff with. Every node adopts every window of the 220 cutoffs the feed
    // gives (the checks need all but four), the member sets stay the full four, so nothing is
    // voided, revised, named or left without, and the engines refuse no cutoff and no window
    // (the counts of `Refusals`). The log of a node is the figure `quiet_log_bytes` makes from
    // the feed, within a tenth, which is what the ceiling of check (j) is derived from.
    let (outcome, own) = quiet();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..4 {
        assert!(
            outcome.record.next[node] >= own.first_window() + REQUIRED_WINDOWS,
            "n{node} adopts next {}",
            outcome.record.next[node]
        );
    }
    let loud: Vec<_> = outcome
        .record
        .notices
        .iter()
        .filter(|(_, _, n)| !matches!(n, Notice::Phase(_)))
        .collect();
    assert!(loud.is_empty(), "{}", said(outcome));
    assert_eq!(outcome.stats.named_after_ms, Vec::<u64>::new());
    assert_eq!(outcome.stats.revisions, 0);
    let counts = own.refusals().counts();
    assert!(counts.cutoffs >= 4 * 220 && counts.windows >= 4 * REQUIRED_WINDOWS);
    assert_eq!((counts.cutoffs_refused, counts.windows_refused), (0, 0));
    let figure = own.quiet_log_bytes(4);
    let log = outcome.stats.log_bytes;
    assert!(
        figure * 9 / 10 <= log && log <= figure * 11 / 10,
        "the log is {log} bytes, the figure {figure}"
    );
    assert!(log <= own.log_ceiling(4));
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_seed_gives_the_same_trace_hash_with_the_real_engine_on_every_run() {
    // Derivation: the trace folds in every event of the run and the bytes each disk gets, and
    // the real engine is deterministic (no clock, no thread, no map in iteration order that
    // reaches a checkpoint), so two runs of three members agree, and the value is pinned: the
    // job `node_sim_real_trace` checks it on x86-64 and ARM64. A change to the protocol or to the
    // engine's encoding changes it and the new value is then written here on purpose.
    let plan = plan(3, Vec::new());
    let first = run(&plan, Bugs::none());
    let second = run(&plan, Bugs::none());
    assert_eq!(first.record.trace, second.record.trace);
    assert!(first.failures.is_empty(), "{:?}", first.failures);
    assert_eq!(
        first.record.trace, PINNED_TRACE,
        "{:#x}",
        first.record.trace
    );
}

// Re-recorded (23 Dec 2026, OA-DSP-085, rows w4-21 and w2-54): a block in an alert keeps its rows, size and place in the off
// half of the flash, and has shortened forms that end in a mark, so the pictures of such seconds move, and a checkpoint's
// state holds the picture's hash (was 0x69d3_4bdf_dd17_afb1). Cut proof: with the off half's blank tag row and alert mark,
// those forms and their mark removed the old value comes back (checked).
// Re-recorded (OA-REG-085): a track's callsign is held over reports without one, and a checkpoint's state holds the names
// (was 0xfa42_da07_8811_e34d). Cut proof: with such a report dropping the name the old value comes back (checked).
// Re-recorded (OA-TRK-453, OA-TRK-454): tracks take up their place and speed otherwise after a ground hold, and the session's
// rules number is in its state (was 0x7fb6_7f55_937b_e889). The same on x86-64 and arm64; `excerpt.checkpoints` moved with it.
const PINNED_TRACE: u64 = 0xdc72_e2e3_d797_dd73;

// REQ: OA-NOD-034
#[test]
fn a_node_that_computes_wrong_is_named_by_every_other_node_and_by_nobody_else() {
    // Derivation: the engine of node 2 is given a changed report after the input hash is made,
    // on every window from the start: its comparison checkpoint differs in state and not in
    // inputs from the three others, who agree. Each of the three names node 2 (two peers that
    // agree hold another state), none names another member, and the checks (a) to (n) pass.
    let plan = plan(4, vec![Fault::Compute { node: 2, from: 0 }]);
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in [0, 1, 3] {
        assert!(
            named_at(&outcome, node, 2).is_some(),
            "n{node}: {}",
            said(&outcome)
        );
    }
    // Until the claim of the fourth member comes, two against two is a disagreement and nobody
    // is named (more than half of the list must hold a claim); each such window at a healthy
    // node is then named, and no healthy node ever says a split or names another member.
    let other: Vec<_> = outcome
        .record
        .notices
        .iter()
        .filter(|(_, _, n)| {
            matches!(n, Notice::Compute { member, .. } if *member != 2)
                || matches!(n, Notice::Split { .. })
        })
        .collect();
    assert!(other.is_empty(), "{other:?}");
    for (t, node, notice) in &outcome.record.notices {
        if let (Notice::Disagree { window, .. }, true) = (notice, *node != 2) {
            let named = outcome.record.notices.iter().any(|(t2, n2, n)| {
                n2 == node
                    && t2 >= t
                    && matches!(n, Notice::Compute { member: 2, window: w, .. } if w == window)
            });
            assert!(
                named,
                "n{node} disagreed at {t} ms on {window} and never named n2"
            );
        }
    }
    assert_eq!(outcome.stats.named_after_ms.len(), 3);
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_node_that_computes_wrong_is_found_by_the_check_made_for_it_with_the_real_engine() {
    // Derivation: with the bug that never names, nobody names node 2 in the plan above, and the
    // check that a node that computes wrong is named in time fails.
    let plan = plan(4, vec![Fault::Compute { node: 2, from: 0 }]);
    let broken = run(&plan, Bugs::none().with(Bug::NeverName));
    assert!(!broken.failures.is_empty(), "{}", said(&broken));
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_bit_flipped_in_one_node_s_engine_is_named_by_the_three_others_after_it_happened() {
    // Derivation: a measurement no source made enters node 3's two lanes at 17.5 s and the record
    // does not say so. Its live checkpoints and its comparison checkpoints then differ from the
    // others' in state and not in inputs, each of the three others names node 3, and the
    // naming comes after the flip.
    let plan = plan(
        4,
        vec![Fault::MemoryFlip {
            node: 3,
            at: 17_462,
            target: Target::State,
            pick: 5,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..3 {
        let at = named_at(&outcome, node, 3);
        assert!(
            at.is_some_and(|t| t > 17_462),
            "n{node}: {at:?}, {}",
            said(&outcome)
        );
    }
}

// REQ: OA-NOD-034, OA-NOD-020
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn check_o_gives_a_flooder_s_window_the_ticks_its_reports_take_to_fetch() {
    // Derivation: node 1 floods and drips its summaries, and its summary of the 19th window lists
    // 2,038 reports no other node has. Each other node asks for them from 105.0 s, when it adopts the
    // window before, 256 a tick: 8 ticks, to 113 s. The wait for an absent member ends before, and
    // they adopt the window at 110.0 s without node 1, while a replay of theirs goes on. (1) Nothing
    // held them up, and the run passes. (2) Were no report lacked, 110.0 s would be too late. (3) An
    // adoption `PROMPT_MS` after the 7 full asks passes, and one a millisecond later fails.
    let plan = Plan::generate(32_500_174).without(&[0, 1, 2, 3]);
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let window = scenario().first_window() + 18;
    let of = |record: &Record| {
        let (failures, _) = check(scenario(), &plan, record);
        let of_window = format!("n0 adopted window {window} ");
        let found = failures.iter().find(|f| f.text.starts_with(&of_window));
        found.map(|f| f.check)
    };
    let lacked = outcome.record.lacked.get(&(0, 1, window)).copied();
    assert_eq!(lacked, Some(2_038));
    // The reports of a member that floods nobody are in when the node comes to the window.
    assert_eq!(outcome.record.lacked.get(&(0, 2, window)), None);
    assert_eq!(of(&outcome.record), None);
    let mut one_ask = outcome.record.clone();
    one_ask.lacked.remove(&(0, 1, window));
    assert_eq!(of(&one_ask), Some('o'));
    let mut late = outcome.record;
    let by = late.adopts[&(0, window - 1)] + 7_000 + PROMPT_MS;
    late.adopts.insert((0, window), by);
    assert_eq!(of(&late), None);
    late.adopts.insert((0, window), by + 1);
    assert_eq!(of(&late), Some('o'));
}

fn dead_plan() -> Plan {
    plan(4, vec![Fault::Dead { node: 3, at: 0 }])
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_member_dead_for_the_whole_run_does_not_stop_comparison_with_the_real_engine() {
    // Derivation: node 3 never starts, so no node holds its summary; each of the other three
    // waits `ABSENT_NS` (10 s) for it past the freeze of the first window and adopts without
    // it: the first window is adopted 10 s later (a second below, two above for the tick) than
    // in the run with nobody missing, the longest lag is within the bound, and every window is
    // adopted by the three. Each says it adopted without member 3.
    assert_eq!(ABSENT_NS, 10_000_000_000);
    let outcome = run(&dead_plan(), Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.stats.cut_off_lag_ms <= CUT_OFF_LAG_MS);
    let (quiet, own) = quiet();
    let first = own.first_window();
    for node in 0..3 {
        assert!(outcome.record.next[node] >= first + REQUIRED_WINDOWS);
        let with = outcome.record.adopts[&(node, first)];
        let without = quiet.record.adopts[&(node, first)];
        let wait = ABSENT_NS / 1_000_000;
        assert!(
            with >= without + wait - 1_000 && with <= without + wait + 2_000,
            "n{node}: adopted at {with} ms, {without} ms with nobody missing"
        );
        assert!(outcome
            .record
            .notices
            .iter()
            .any(|(_, n, notice)| *n == node
                && matches!(notice, Notice::Without { members, .. } if members == &[3])));
    }
    assert_eq!(outcome.stats.deep_sessions, 0);
}

/// Four members of which member 3 gives two summaries of every window (odd peers, node 1, one
/// report more than the others) for the whole run, and node 1 is cut off from nodes 0 and 2 from
/// `from` to `to` ms.
fn cut_off_plan(from: u64, to: u64) -> Plan {
    plan(
        4,
        vec![
            Fault::Loss {
                scope: Scope::Pair(1, 0),
                from,
                to,
                permille: 1_000,
                salt: 1,
            },
            Fault::Loss {
                scope: Scope::Pair(1, 2),
                from,
                to,
                permille: 1_000,
                salt: 2,
            },
            Fault::TwoSummaries {
                node: 3,
                from: 0,
                to: WHOLE_RUN,
            },
        ],
    )
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_cut_off_longer_than_the_memory_is_made_up_from_the_log_with_the_real_engine() {
    // Derivation: member 3 gives node 1 a summary of each window with one report more than it
    // gives nodes 0 and 2, for the whole run, and node 1 is cut off from 0 and 2 for 60 s while
    // the nodes keep 8 windows (40 s). Each side holds one of the two summaries of every window
    // of the cut-off and never sees the other; when it heals the windows older than the memory
    // are not asked for by anyone, and the two sides' records differ for good unless the search
    // reads the log: with `Bug::NoOldSearch` check (n) fails. With it each healthy node ends
    // with member 3 void in the same windows, the first of the lie among them, no honest peer
    // is said to hold a wrong record, and the run read the logs (`deep_sessions`).
    let plan = cut_off_plan(20_000, 80_000);
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(
        outcome
            .record
            .notices
            .iter()
            .all(|(_, _, n)| !matches!(n, Notice::Record { .. })),
        "a peer was blamed: {}",
        said(&outcome)
    );
    let seen: Vec<Vec<u64>> = (0..3).map(|n| windows_void_of(&outcome, n, 3)).collect();
    assert!(seen.iter().all(|v| *v == seen[0]), "{seen:?}");
    assert!(seen[0].len() >= 30, "{}", seen[0].len());
    assert!(seen[0].contains(&0), "the first window of the lie is void");
    assert!(outcome.stats.deep_sessions >= 1, "{}", said(&outcome));
    let broken = run(&plan, Bugs::none().with(Bug::NoOldSearch));
    assert!(letters(&broken).contains(&'n'), "{:?}", broken.failures);
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_node_that_crashes_and_restarts_adopts_again_from_its_disk_with_the_real_engine() {
    // Derivation: node 1 stops at 60 s, loses half the writes not yet synced (the last one torn),
    // and starts 15 s later. It reads its log, replays the windows it holds, and goes on with
    // the feed from its restart; the others go on without it meanwhile (nothing fails), and at
    // the end it has adopted what the others have. The run says the restart once.
    let plan = plan(
        4,
        vec![Fault::Crash {
            node: 1,
            at: 60_000,
            down_ms: 15_000,
            keep_permille: 500,
            torn: true,
            flip: Flip::None,
            salt: 3,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(
        outcome.record.restarts.len(),
        1,
        "{:?}",
        outcome.record.restarts
    );
    assert_eq!(outcome.record.restarts[0].0, 1);
    assert!(outcome.record.up.iter().all(|up| *up));
    assert!(
        outcome.record.next[1] >= scenario().first_window() + REQUIRED_WINDOWS,
        "{}",
        said(&outcome)
    );
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_member_that_signs_two_summaries_is_voided_by_the_others_with_the_real_engine() {
    // Derivation: member 1 of four sends the odd peers (3) a summary with one more report than it
    // sends the even ones (0 and 2), for every window from 5 s to the end. Without the rule
    // that two summaries void the member (the first is kept) nodes 0 and 3 hold equal covers and
    // different inputs for ever and check (i) fails; with it each of the three others has the
    // member void for windows, and the checks pass.
    let plan = plan(
        4,
        vec![Fault::TwoSummaries {
            node: 1,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(voided_by_healthy(&outcome, 1), 3, "{}", said(&outcome));
    let broken = run(&plan, Bugs::none().with(Bug::FirstSummaryWins));
    assert!(letters(&broken).contains(&'i'), "{:?}", broken.failures);
}

// REQ: OA-NOD-034
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_member_that_floods_does_not_make_a_healthy_log_or_memory_grow_past_the_budgets() {
    // Derivation: member 2 sends every peer, every second, summaries of windows far ahead,
    // summaries of more reports than a window holds, eight different checkpoints for one window
    // and valid summaries of 1,024 to 2,047 reports for each of eight windows (the real
    // engine's flood, see `flood_leaves`). What a healthy node writes to its log of them is at
    // most what its two buckets let in over the run, so its log is at most that above a quiet
    // log, and below the ceiling of (j); what it holds of member 2 is within the buckets.
    // Limit: at this flood size the buckets are not reached (a node holds 2.5 MB of the 132 MB
    // they would let in, and its log is 2.2 MB above a quiet one), so removing the charge to a
    // bucket does not fail this test; the toy's flood test (`sim.rs`) is the one that reaches
    // them. What fails here is a flood that stops the real engine's nodes agreeing, or a log past
    // its ceiling.
    let plan = plan(
        4,
        vec![Fault::Flood {
            node: 2,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let (quiet, own) = quiet();
    let (burst, refill) = summary_budget(<RealEngine as Engine>::MAX_ITEMS, own.keep_windows());
    let run_ticks = 250;
    let in_all = 2 * (burst + refill * run_ticks);
    println!(
        "flood: held {} of {in_all} bytes the buckets let in, log {} bytes against {} quiet and a ceiling of {}",
        outcome.stats.held_bytes,
        outcome.stats.log_bytes,
        quiet.stats.log_bytes,
        own.log_ceiling(4)
    );
    assert!(outcome.stats.log_bytes <= own.log_ceiling(4));
    assert!(
        outcome.stats.held_bytes <= in_all,
        "{} held, {in_all}",
        outcome.stats.held_bytes
    );
    assert!(
        outcome.stats.log_bytes <= quiet.stats.log_bytes + in_all,
        "{} against {} and {in_all}",
        outcome.stats.log_bytes,
        quiet.stats.log_bytes
    );
}

/// Whether any node but `node` named it for a compute fault, said it equivocated, or voided it.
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

// REQ: OA-NOD-054
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_node_on_battery_for_a_stretch_runs_its_live_lane_alone_and_adopts_what_it_skipped_with_the_real_engine(
) {
    // Derivation: four members, node 1 on battery from 60 s to 105 s (nine windows of the
    // excerpt). Its live lane makes the checkpoint of every window it makes in the run with no
    // fault (the marks of its disk), it sends nothing from 60 s to 105 s, adopts nothing in that
    // time, and then adopts every window it skipped, publishes each in order within the heal bound
    // of check (n); nobody names it; every check passes.
    let plan = plan(
        4,
        vec![Fault::Power {
            node: 1,
            from: 60_000,
            to: 105_000,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    let (quiet, own) = quiet();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.record.battery_sends.is_empty());
    assert!(!live_marks(&outcome.record, 1).is_empty());
    assert_eq!(
        live_lane_differences(&outcome.record, &quiet.record, 1),
        Vec::<u64>::new()
    );
    assert!(!named_by_peers(&outcome, 1), "{}", said(&outcome));
    assert!(outcome.stats.skipped_windows >= 8, "{:?}", outcome.stats);
    let (dropped, caught, _) = outcome.record.standalone[1];
    assert!(dropped > 100 && caught >= outcome.stats.skipped_windows);
    for node in 0..4 {
        assert!(outcome.record.next[node] >= own.first_window() + REQUIRED_WINDOWS);
    }
}

// REQ: OA-NOD-054
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_node_on_battery_to_the_end_of_the_run_is_a_silent_member_with_the_real_engine() {
    // Derivation: node 1 goes on battery at 60 s and the host never returns: the other three
    // adopt every window as for a member gone (check (h)), nobody is named, node 1 sends nothing
    // and adopts nothing from 60 s, and its live lane is the fault-free run's.
    let plan = plan(
        4,
        vec![Fault::Power {
            node: 1,
            from: 60_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    let (quiet, own) = quiet();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.record.battery_sends.is_empty());
    assert_eq!(
        live_lane_differences(&outcome.record, &quiet.record, 1),
        Vec::<u64>::new()
    );
    assert!(!named_by_peers(&outcome, 1));
    for node in [0, 2, 3] {
        assert!(outcome.record.next[node] >= own.first_window() + REQUIRED_WINDOWS);
    }
    assert!(outcome.record.next[1] < quiet.record.next[1] - 10);
    assert_eq!(outcome.record.standalone[1].1, 0);
}

// REQ: OA-NOD-055
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn late_frames_hold_the_comparison_step_of_the_node_and_nothing_else_with_the_real_engine() {
    // Derivation: node 1 is told its frame was late at every cutoff from 60 s to 90 s: it takes
    // no comparison step meanwhile and the link stays open; its live lane is the fault-free run's
    // and every check passes.
    let plan = plan(
        4,
        vec![Fault::Late {
            node: 1,
            from: 60_000,
            to: 90_000,
        }],
    );
    let outcome = run(&plan, Bugs::none());
    let (quiet, _) = quiet();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(
        live_lane_differences(&outcome.record, &quiet.record, 1),
        Vec::<u64>::new()
    );
    assert!(!named_by_peers(&outcome, 1));
    assert!(outcome.record.standalone[1].2 > 20);
    assert_eq!(outcome.record.standalone[1].0, 0);
    // The count alone does not show the step held: the node adopts no window from two ticks
    // after the first late frame until the last.
    let during: Vec<u64> = outcome
        .record
        .adopts
        .iter()
        .filter(|((node, _), t)| *node == 1 && **t > 62_100 && **t < 90_000)
        .map(|((_, window), _)| *window)
        .collect();
    assert!(during.is_empty(), "adopted while held: {during:?}");
}

// REQ: OA-NOD-056
#[test]
#[ignore = "slow: a real-engine plan the after-land workflow runs"]
fn a_node_on_battery_past_the_lane_s_windows_loses_no_report_with_the_real_engine() {
    // Derivation: three members with the production memory of 64 windows, the excerpt given over
    // again after its end, node 1 on battery from 10 s to 380 s: 74 windows, more than the 64 the
    // regional lane holds, so the later ones are read back from the node's log. Every check
    // passes, (t) among them: no summary lacks a report the log held.
    let plan = plan(
        3,
        vec![
            Fault::Memory {
                keep: 64,
                run_ms: 540_000,
            },
            Fault::Power {
                node: 1,
                from: 10_000,
                to: 380_000,
            },
        ],
    );
    let mut inputs = common::inputs().clone();
    excerpt::without_the_machine(&mut inputs);
    let looped = RealScenario::new(inputs).unwrap().looped();
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let outcome = run_real(&looped, &plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{}", said(&outcome));
    assert!(outcome.stats.skipped_windows > 64, "{:?}", outcome.stats);
}
