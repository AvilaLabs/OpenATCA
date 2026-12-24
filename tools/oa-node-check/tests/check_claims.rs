//! Checks (b) and (i) of the simulator: whose claims a split is counted of, and when a checkpoint that
//! is still to be sent is asked for.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::{Bugs, Cell, Cover, LaneKind, Run, TICK_MS};
use oa_node_check::sim::check::{check, Failure};
use oa_node_check::sim::plan::{Fault, Plan};
use oa_node_check::sim::run::{run_plan, Outcome};
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::{Record, Scenario, END_MS};

fn run(plan: &Plan) -> (ToyScenario, Outcome) {
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let outcome = run_plan(plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    (scenario, outcome)
}

// REQ: OA-NOD-030
#[test]
fn a_member_proved_to_give_two_claims_is_no_holder_of_an_even_split() {
    // Derivation: nodes 1 and 4 compute the third window wrong in the same way, node 2 is cut off, and
    // node 0 floods with claims. Node 3 has the right claim of node 0 at 30.0 s and one that contradicts
    // it at 31.0 s, before the second wrong claim at 31.03 s: it counts node 0 no more, one stands
    // against two, and it says that they disagree. Node 3 would have held two against two, and its
    // saying no split fails, were the contradicting claims to come a tick later, after the second
    // wrong one, or were the claim at 31.0 s a revision of the right one.
    let plan = Plan::generate(34_105_138).without(&[0, 2, 3, 4, 5, 6, 7, 10, 12]);
    let (scenario, outcome) = run(&plan);
    let window = scenario.first_window() + 2;
    let text = format!("n3 held an even split of comparison window {window} and did not");
    for revision in [false, true] {
        let mut record = outcome.record.clone();
        let of = (0, LaneKind::Compare, window);
        let claims = record.received.get_mut(&of).unwrap();
        claims.retain(|got| got.0 == 3);
        claims.sort_by_key(|got| got.3);
        if revision {
            claims.truncate(2);
            let more = |run: &Run| Run {
                cell: Cell {
                    present: run.cell.present | 1 << 63,
                    ..run.cell
                },
                ..*run
            };
            claims[1].2 = Cover::from_runs(claims[0].2.runs().iter().map(more).collect());
        } else {
            claims[1..].iter_mut().for_each(|got| got.3 += TICK_MS);
        }
        let (failures, _) = check(&scenario, &plan, &record);
        assert!(failures.iter().any(|f| f.text.starts_with(&text)));
    }
}

// REQ: OA-NOD-020
#[test]
fn a_claim_a_node_lost_or_refused_as_too_far_ahead_is_not_one_it_counts() {
    // Derivation: a node counts the claims it was given but those a crash took off its disk before the
    // sync, and those of windows beyond its ceiling, which it refuses. In the first plan n3 crashes 7 ms
    // after a wrong claim came. In the other two node 1 is on battery and then has late frames, so it
    // stands still while the claims of the others run ahead of it. With the loss taken off the record,
    // or with node 1 having adopted every window at the start, the same claims count and (b) fails.
    let held_back = |seed: u64| {
        let mut plan = Plan::generate(seed);
        let (node, from, to) = (1, 40_000, 100_000);
        plan.faults.push(Fault::Power { node, from, to });
        let (from, to) = (103_000, 170_000);
        plan.faults.push(Fault::Late { node, from, to });
        plan
    };
    let not_lost: fn(&mut Record) = |record| record.dropped.clear();
    let not_behind: fn(&mut Record) = |record| {
        let of_node = record.adopts.iter_mut().filter(|((node, _), _)| *node == 1);
        of_node.for_each(|(_, at)| *at = 0);
    };
    for (plan, change) in [
        (Plan::generate(42_201_179).without(&[3, 4, 6, 7]), not_lost),
        (held_back(64), not_behind),
        (held_back(109), not_behind),
    ] {
        let seed = plan.seed;
        let (scenario, mut outcome) = run(&plan);
        change(&mut outcome.record);
        let (failures, _) = check(&scenario, &plan, &outcome.record);
        let counted = |f: &Failure| f.check == 'b' && f.text.contains("counts.rs");
        assert!(failures.iter().any(counted), "seed {seed}: {failures:?}");
    }
}

// REQ: OA-NOD-020
#[test]
fn check_i_gives_a_checkpoint_of_a_late_value_the_tick_it_takes_to_send() {
    // Derivation: node 1 floods. Its second value of the seventh window comes to the others at 226 s in
    // a form they may take, long after the window left their memory, and node 0 ends the replay that
    // takes it in with the run, at 250 s: its log holds what the others hold, and its checkpoint waits
    // for the sync. The bound of the value is not over, so the check asks in the run gone on with.
    // Had the log held it for a tick and more, a checkpoint not sent would fail.
    let plan = Plan::generate(34_111_920).without(&[0, 1, 2, 7, 8]);
    let (scenario, outcome) = run(&plan);
    assert_eq!(outcome.stats.settled_later, (1, 0));
    let window = scenario.first_window() + 6;
    let failed = |record: &Record| {
        let (failures, _) = check(&scenario, &plan, record);
        failures.iter().any(|f| f.check == 'i')
    };
    assert!(!failed(&outcome.record));
    let mut early = outcome.record;
    let changed = early.held_sets.get_mut(&(0, window)).unwrap();
    let last = changed.last_mut().unwrap();
    assert!(last.0 + TICK_MS > END_MS, "{}", last.0);
    last.0 = END_MS - TICK_MS - 1;
    assert!(failed(&early));
}
