//! Check (b) of the simulator: whose claims a split is counted of.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::{Bugs, Cell, Cover, LaneKind, Notice, Run, TICK_MS};
use oa_node_check::sim::check::{check, Failure};
use oa_node_check::sim::plan::{Fault, Plan};
use oa_node_check::sim::run::{run_plan, run_seed, Outcome};
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::{Record, Scenario};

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

// REQ: OA-NOD-030
#[test]
fn a_node_that_held_two_claims_of_a_member_before_it_adopted_the_window_is_not_to_name_a_compute_fault(
) {
    // Derivation: node 0 computes wrong and sends different claims to different peers, and node 2,
    // cut from node 1, adopts the sixth window 10 ms after node 0's second claim of it came. It never holds
    // its own claim beside one of node 0 that counts, so it says that the member gave two claims, and
    // names no compute fault; the other three do. Were the second claim to come after node 2 had its own
    // and those of two others, node 2 would have had to name it, and (b) fails.
    let outcome = run_seed(50_806_833, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let scenario = ToyScenario {
        seed: outcome.plan.seed,
        crowd: 0,
    };
    let window = scenario.first_window() + 5;
    let said = |of: fn(&Notice) -> bool| {
        let notices = outcome.record.notices.iter();
        let mut nodes: Vec<usize> = notices
            .filter(|(_, _, n)| of(n))
            .map(|(_, n, _)| *n)
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    };
    assert_eq!(
        said(|n| matches!(n, Notice::Compute { member: 0, .. })),
        vec![0, 1, 3]
    );
    assert!(said(|n| matches!(n, Notice::Equivocation { member: 0, .. })).contains(&2));
    let own = outcome.record.adopts[&(2, window)];
    let mut record = outcome.record.clone();
    let of = (0, LaneKind::Compare, window);
    let claims = record.received.get_mut(&of).unwrap();
    claims.retain(|got| got.0 == 2);
    claims.sort_by_key(|got| got.3);
    assert!(claims[1].3 < own);
    claims[1..].iter_mut().for_each(|got| got.3 = own + 1_000);
    let (failures, _) = check(&scenario, &outcome.plan, &record);
    assert!(failures
        .iter()
        .any(|f| f.check == 'b' && f.text.starts_with("n2 never named n0")));
}
