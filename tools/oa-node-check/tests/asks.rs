//! The order in which a node asks its peers for the reports it lacks, seen in runs of the simulator.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_node_check::machine::Bugs;
use oa_node_check::sim::plan::Plan;
use oa_node_check::sim::run::run_plan;
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::Scenario;

// REQ: OA-NOD-029
#[test]
fn a_report_that_one_of_two_summaries_lists_is_asked_of_the_member_first() {
    // Derivation: member 1 gives node 3 a summary of the 18th window with a report more than the one
    // it gives nodes 0, 2 and 4, so their checkpoints cover member 1 and none of them holds the report.
    // Member 1 serves it when asked. Node 3 lacks one report when it comes to the window, asks member 1
    // first and adopts the window within two ticks of the one before. Were the three asked before, the
    // report would come three ticks later.
    let plan = Plan::generate(33_509_949).without(&[1, 2, 3, 5]);
    let window = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    }
    .first_window()
        + 17;
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let record = outcome.record;
    assert_eq!(record.lacked.get(&(3, 1, window)), Some(&1));
    let (before, at) = (record.adopts[&(3, window - 1)], record.adopts[&(3, window)]);
    assert!(at <= before + 2_000, "{before} {at}");
}
