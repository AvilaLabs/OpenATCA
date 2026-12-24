//! Check (o) of the simulator: what it counts the time of a window from, and that it still fails a
//! node a replay held up.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::{Bug, Bugs, Notice};
use oa_node_check::sim::check::{check, last_new_value, nominal_ready_ms, Failure, PROMPT_MS};
use oa_node_check::sim::plan::Plan;
use oa_node_check::sim::run::run_plan;
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::{Record, Scenario};

/// Whether check (o) says `text`.
fn says(failures: &[Failure], text: &str) -> bool {
    failures
        .iter()
        .any(|f| f.check == 'o' && f.text.contains(text))
}

/// A run in which node 1 adopts the 15th window in a replay, and that window. Node 1 is cut off to
/// 75.2 s while node 4 floods, and with one bucket for a member's summaries (the planted bug) those
/// it then takes from its session empty the bucket of node 4 at 79.0 s. The summary of node 4 for
/// the window comes at 79.0 s and each second after, and is refused until the bucket has filled for
/// it, at 89.0 s. So node 1 adopts the window at 90.0 s, 1 s after it holds the summary.
fn refused_summary() -> (Plan, ToyScenario, Record, u64) {
    let plan = Plan::generate(23_109_341).without(&[1, 2, 3]);
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let outcome = run_plan(&plan, Bugs::none().with(Bug::OneSummaryBucket)).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let window = scenario.first_window() + 14;
    (plan, scenario, outcome.record, window)
}

// REQ: OA-NOD-020
#[test]
fn check_o_counts_a_summary_from_when_the_node_holds_it_and_not_from_when_it_was_refused() {
    // Derivation: node 1 holds nothing of node 4 for the ten seconds its summary is refused, so the
    // time counts from 89 s and not from the first arrival at 79 s, and the run passes.
    let (_, _, record, window) = refused_summary();
    let arrived = last_new_value(&record, 4, window, &[1]);
    let kept = record.kept.get(&(1, 4, window)).copied();
    assert!(arrived < 80_000, "{arrived}");
    assert!(kept.is_some_and(|t| t >= 89_000), "{kept:?}");
}

// REQ: OA-NOD-020
#[test]
fn check_o_still_fails_a_late_adoption_and_takes_a_refusal_only_from_a_budget_notice_near_it() {
    // Derivation: node 1 is said to have run out of budget for node 4. (1) An adoption more than
    // `PROMPT_MS` later is one the replay held up, and fails. (2) Without the notice, or (3) with it
    // 200 s before, when a bucket fills in 55 s and nothing was refused between, nothing explains why
    // the summary that came at 79 s was not held, and the adoption at 90 s fails.
    let (plan, scenario, record, window) = refused_summary();
    let of = format!("n1 adopted window {window} ");
    let fails = |record: &Record| {
        let (failures, _) = check(&scenario, &plan, record);
        says(&failures, &of)
    };
    assert!(!fails(&record));
    let mut late = record.clone();
    *late.adopts.get_mut(&(1, window)).unwrap() += PROMPT_MS + 5_000;
    assert!(fails(&late));
    let budget = |notice: &Notice| *notice == Notice::Budget { member: 4 };
    let mut unsaid = record.clone();
    unsaid
        .notices
        .retain(|(_, node, notice)| *node != 1 || !budget(notice));
    assert!(fails(&unsaid));
    let mut long_ago = unsaid.clone();
    long_ago
        .notices
        .insert(0, (0, 1, Notice::Budget { member: 4 }));
    assert!(fails(&long_ago));
}

// REQ: OA-NOD-020
#[test]
fn check_o_gives_a_window_a_tick_for_each_256_reports_a_member_lists_and_the_node_lacks() {
    // Derivation: the window is ready at 85 s, and node 1 has waited for an absent member by 95 s.
    // Were node 4 to list 3,328 reports for it that node 1 lacks, node 1 would ask for 256 a tick
    // from when it adopted the window before, at 77 s: 13 ticks. (1) An adoption `PROMPT_MS` after them
    // passes and (2) one a millisecond later, that something else held up, fails; so does (3) the first
    // with 3,327 listed, which is 12 full asks and one `PROMPT_MS` has room for. (4) However many a member
    // lists, the node waits for it no longer than for one that says nothing: `PROMPT_MS` after 95 s
    // passes and a millisecond more does not.
    let (plan, scenario, record, window) = refused_summary();
    let fails = |lacked: usize, adopted: u64| {
        let mut record = record.clone();
        record.lacked.insert((1, 4, window), lacked);
        record.adopts.insert((1, window), adopted);
        let (failures, _) = check(&scenario, &plan, &record);
        says(&failures, &format!("n1 adopted window {window} "))
    };
    let before = record.adopts[&(1, window - 1)];
    let kept = record.kept[&(1, 4, window)];
    let ready = nominal_ready_ms(scenario.first_window(), window);
    let (asked, absent) = (before + 13_000, ready + 10_000);
    assert!(kept < asked && asked < absent, "{kept} {before}");
    assert!(!fails(13 * 256, asked + PROMPT_MS));
    assert!(fails(13 * 256, asked + PROMPT_MS + 1));
    assert!(fails(13 * 256 - 1, asked + PROMPT_MS));
    assert!(!fails(1_000_000, absent + PROMPT_MS));
    assert!(fails(1_000_000, absent + PROMPT_MS + 1));
}
