//! Running a seed (shell): make the plan, run the world, check the record; and, for a failure,
//! reduce the plan and say how to replay it.

use super::check::{
    check, check_i_later, check_m_later, check_r_later, healed_at, records_apart, Failure, Stats,
    SETTLE_END_MS,
};
use super::plan::{Fault, Plan};
use super::real::RealScenario;
use super::toy::ToyScenario;
use super::world::{Record, Scenario, World, END_MS};
use crate::machine::{Bug, Bugs};

/// Everything one run of the toy engine gives.
// A7.2: cold struct, size guard waived: one per run
pub struct Outcome {
    pub plan: Plan,
    pub record: Record,
    pub failures: Vec<Failure>,
    pub stats: Stats,
}

/// The planted bugs, by the name the command line gives them.
pub const BUGS: [(&str, Bug); 25] = [
    ("publish-before-sync", Bug::PublishBeforeSync),
    ("trust-after-one-match", Bug::TrustAfterOneMatch),
    ("skip-fetched-hash-check", Bug::SkipFetchedHashCheck),
    ("pick-side-in-split", Bug::PickSideInSplit),
    ("peer-data-in-live-lane", Bug::PeerDataInLiveLane),
    ("no-relay", Bug::NoRelay),
    ("never-name", Bug::NeverName),
    ("never-revise", Bug::NeverRevise),
    ("shrink-revision", Bug::ShrinkRevision),
    ("sets-ignored", Bug::SetsIgnored),
    ("first-summary-wins", Bug::FirstSummaryWins),
    ("trust-relay", Bug::TrustRelay),
    ("ask-listers-only", Bug::AskListersOnly),
    ("unheard-left-out", Bug::UnheardLeftOut),
    ("no-replay-budget", Bug::NoReplayBudget),
    ("no-old-search", Bug::NoOldSearch),
    ("name-on-half", Bug::NameOnHalf),
    ("trust-after-eleven", Bug::TrustAfterEleven),
    ("matches-not-in-a-row", Bug::MatchesNotInARow),
    ("first-lane-waits", Bug::FirstLaneWaits),
    ("whole-log-read", Bug::WholeLogRead),
    ("no-audit", Bug::NoAudit),
    ("budget-stays-empty", Bug::BudgetStaysEmpty),
    ("one-summary-bucket", Bug::OneSummaryBucket),
    ("no-kept", Bug::NoKept),
];

pub fn bug_named(name: &str) -> Option<Bug> {
    BUGS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

pub fn bug_name(bug: Bug) -> &'static str {
    BUGS.iter().find(|(_, b)| *b == bug).map_or("?", |(n, _)| n)
}

/// Runs a plan with the toy engine.
pub fn run_plan(plan: &Plan, bugs: Bugs) -> Result<Outcome, String> {
    run_crowded(plan, bugs, 0)
}

/// Runs a plan with the toy engine and `crowd` reports more in each cutoff.
pub fn run_crowded(plan: &Plan, bugs: Bugs, crowd: u64) -> Result<Outcome, String> {
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd,
    };
    run_scenario(&scenario, plan, bugs)
}

/// Runs a plan with the regional engine, on the excerpt `scenario` holds.
pub fn run_real(scenario: &RealScenario, plan: &Plan, bugs: Bugs) -> Result<Outcome, String> {
    run_scenario(scenario, plan, bugs)
}

/// Runs a plan in the world of a scenario and checks the record. When healthy nodes hold different
/// records at the end the run is made again to `SETTLE_END_MS`, to tell a difference on its way
/// to be settled from one that stays (check (r)), and so it is when check (m) gave a window more
/// time than the run had, or a value of an old window came too late for check (i) to ask at the end;
/// the outcome is of the first run, with what the longer one failed.
pub fn run_scenario<S: Scenario>(scenario: &S, plan: &Plan, bugs: Bugs) -> Result<Outcome, String> {
    let record = World::new(scenario, plan, bugs).run()?;
    let (mut failures, mut stats) = check(scenario, plan, &record);
    let first = scenario.first_window();
    let apart = plan.end_ms().0 == END_MS && records_apart(first, plan, &record).is_some();
    if apart || !stats.heal_later.is_empty() || stats.settle_later > 0 {
        let mut longer = plan.clone();
        longer.faults.push(Fault::Memory {
            keep: plan.keep_windows(scenario.keep_windows()),
            run_ms: SETTLE_END_MS,
        });
        let later = World::new(scenario, &longer, bugs).run()?;
        let (late, healing) = check_m_later(scenario, &longer, &later, &stats.heal_later);
        failures.extend(late);
        stats.healing = stats.healing.plus(healing);
        if stats.settle_later > 0 {
            let (asked, failure) = check_i_later(scenario, &longer, &later, stats.settle_later);
            stats.settled_later.0 += u64::from(asked);
            stats.settled_later.1 += u64::from(!asked);
            failures.extend(failure);
        }
        if apart {
            let failure = check_r_later(first, &longer, &later);
            if failure.is_none() {
                stats.healed_ms = healed_at(first, &longer, &later);
            }
            failures.extend(failure);
        }
    }
    Ok(Outcome {
        plan: plan.clone(),
        record,
        failures,
        stats,
    })
}

/// Runs the plan a seed makes.
pub fn run_seed(seed: u64, bugs: Bugs) -> Result<Outcome, String> {
    run_plan(&Plan::generate(seed), bugs)
}

/// Drops faults one at a time while the run still fails the same check; returns the places of
/// the faults dropped (in the seed's own plan) and the reduced plan.
pub fn shrink(seed: u64, bugs: Bugs, check_letter: char) -> Result<(Vec<usize>, Plan), String> {
    shrink_by(seed, check_letter, |plan| run_plan(plan, bugs))
}

/// [`shrink`] for the regional engine.
pub fn shrink_real(
    scenario: &RealScenario,
    seed: u64,
    bugs: Bugs,
    check_letter: char,
) -> Result<(Vec<usize>, Plan), String> {
    shrink_by(seed, check_letter, |plan| run_real(scenario, plan, bugs))
}

fn shrink_by(
    seed: u64,
    check_letter: char,
    run: impl Fn(&Plan) -> Result<Outcome, String>,
) -> Result<(Vec<usize>, Plan), String> {
    let full = Plan::generate(seed);
    let mut dropped: Vec<usize> = Vec::new();
    for i in 0..full.faults.len() {
        let mut trial = dropped.clone();
        trial.push(i);
        let outcome = run(&full.without(&trial))?;
        if outcome.failures.iter().any(|f| f.check == check_letter) {
            dropped = trial;
        }
    }
    let plan = full.without(&dropped);
    Ok((dropped, plan))
}

/// The command that replays a run.
pub fn replay_command(seed: u64, bugs: Bugs, dropped: &[usize]) -> String {
    let mut command = format!("oa-node-sim replay {seed}");
    for (name, bug) in BUGS {
        if bugs.has(bug) {
            command.push_str(&format!(" --bug {name}"));
        }
    }
    if !dropped.is_empty() {
        let list: Vec<String> = dropped.iter().map(ToString::to_string).collect();
        command.push_str(&format!(" --drop {}", list.join(",")));
    }
    command
}
