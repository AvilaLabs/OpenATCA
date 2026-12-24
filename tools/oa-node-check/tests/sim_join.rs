//! A member that joins a network that has run for a while, with an empty log (docs/NODE_NETWORK.md
//! section 6d): the simulator's nodes with the toy engine.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::{Bugs, LaneKind, Notice, Phase};
use oa_node_check::sim::plan::{Fault, Flip, Plan};
use oa_node_check::sim::run::run_plan;
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::Scenario;
use std::io::Write;

/// Three nodes that keep `keep` windows, the last of which begins with an empty log at `at` ms: it
/// stops at the first millisecond, and nothing it wrote is on its disk.
fn joins(at: u64, keep: u64, run_ms: u64) -> Plan {
    Plan {
        seed: 21,
        members: 3,
        faults: vec![
            Fault::Memory { keep, run_ms },
            Fault::Crash {
                node: 2,
                at: 1,
                down_ms: at,
                keep_permille: 0,
                torn: false,
                flip: Flip::None,
                salt: 1,
            },
        ],
    }
}

// REQ: OA-NOD-069
#[test]
fn a_member_that_joins_late_with_an_empty_log_is_trusted_after_its_matches_and_has_every_window() {
    // Derivation: a network keeps 64 windows (320 s) or 6 (30 s) in memory, so a member that joins at 60 s
    // finds every window in its peers' memory in the first plan and not in the second, and one that joins
    // at 150 or 400 s must have its peers read their logs. It adopts at most 2 windows a tick for the toy
    // engine, and counts 12 matches in a row. Check (g) gives a window a bound from the start of the run,
    // which a member that joins after it cannot keep: what it says of node 2 is left out in the last plan.
    for (at, keep) in [(60_000, 64), (60_000, 6), (150_000, 6), (400_000, 64)] {
        let outcome = run_plan(&joins(at, keep, at + 400_000), Bugs::none()).unwrap();
        let mut failures = outcome.failures;
        if at == 400_000 {
            failures.retain(|f| f.check != 'g' || !f.text.starts_with("healthy n2 adopted"));
        }
        assert!(failures.is_empty(), "at {at} keep {keep}: {failures:?}");
        let record = &outcome.record;
        let phases: Vec<(u64, Phase)> = record
            .notices
            .iter()
            .filter_map(|(time, node, notice)| match notice {
                Notice::Phase(phase) if *node == 2 && *time >= at => Some((*time, *phase)),
                _ => None,
            })
            .collect();
        assert_eq!(phases[0].1, Phase::Shadow { matched: 0 });
        let trusted = phases.iter().position(|(_, p)| *p == Phase::Trusted);
        let trusted = trusted.unwrap();
        assert_eq!(phases[trusted - 1].1, Phase::Shadow { matched: 11 });
        assert_eq!(trusted, phases.len() - 1);
        let windows = |node: usize| {
            let of = record.published.keys();
            of.filter(|(n, lane, _)| *n == node && *lane == LaneKind::Compare)
                .map(|(_, _, window)| *window)
                .collect::<Vec<_>>()
        };
        let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
        assert_eq!(windows(2).first(), Some(&first));
        assert_eq!(windows(2), windows(0));
        // Past the test's capture, so that a run that passes shows the figure.
        let took = phases[trusted].0 - at;
        let figure = format!("joined at {at} ms, {keep} windows kept: trusted after {took} ms\n");
        std::io::stderr().write_all(figure.as_bytes()).unwrap();
    }
}
