//! The seeded simulation of several nodes (docs/NODE_NETWORK.md section 11): the same seed gives
//! the same run, the checks pass on a fixed set of seeds, and every planted bug is found.
//!
//! The nodes here run the toy engine (a hash over its inputs), which exercises the protocol and
//! says nothing about the regional engine.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::{
    claim_bytes, summary_budget, Bug, Bugs, Cell, Cover, Engine, LaneKind, Notice, Phase, Relation,
    ABSENT_NS,
};
use oa_node_check::sim::check::{
    CUT_OFF_LAG_MS, LOG_CEILING, NAME_BOUND_MS, REPLAY_SPAN_MS, REQUIRED_WINDOWS,
};
use oa_node_check::sim::plan::{Fault, Plan, WHOLE_RUN};
use oa_node_check::sim::rng::{mix, Rng};
use oa_node_check::sim::run::{
    bug_name, bug_named, replay_command, run_crowded, run_plan, run_seed, shrink, BUGS,
};
use oa_node_check::sim::toy::{ToyEngine, ToyScenario};
use oa_node_check::sim::world::Scenario;

fn failed_checks(seed: u64, bugs: Bugs) -> Vec<char> {
    let outcome = run_seed(seed, bugs).unwrap();
    let mut letters: Vec<char> = outcome.failures.iter().map(|f| f.check).collect();
    letters.sort_unstable();
    letters.dedup();
    letters
}

// REQ: OA-NOD-018
#[test]
fn the_generator_is_splitmix64_and_a_seed_fixes_its_stream() {
    // Derivation: SplitMix64 (Steele, Lea and Flood 2014) from state 0 gives 0xE220A8397B1DCDAF
    // as its first output and from state 1 gives 0x910A2DEC89025CC1 (the published reference
    // values), and `mix` is one round of it. Two streams of one seed are the same and a
    // different seed gives a different stream.
    assert_eq!(mix(0), 0xE220_A839_7B1D_CDAF);
    assert_eq!(mix(1), 0x910A_2DEC_8902_5CC1);
    let mut a = Rng::new(42);
    let mut b = Rng::new(42);
    let mut c = Rng::new(43);
    let first: Vec<u64> = (0..8).map(|_| a.next_u64()).collect();
    assert_eq!(first, (0..8).map(|_| b.next_u64()).collect::<Vec<u64>>());
    assert_ne!(first, (0..8).map(|_| c.next_u64()).collect::<Vec<u64>>());
    let mut d = Rng::new(9);
    assert!((0..1000).all(|_| d.range(5, 8) >= 5 && d.range(5, 8) <= 8));
    assert_eq!(d.below(0), 0);
}

// REQ: OA-NOD-018
#[test]
fn a_seed_gives_the_same_trace_hash_on_every_run_and_every_build() {
    // Derivation: the trace hash folds in every event the simulator processes, in order, and the
    // bytes that reach each disk, so two runs that differ anywhere differ here. The values
    // below were made by the debug build and checked against the release build (the CI job
    // `node_sim` runs this test in release); a change to the protocol changes them, and the
    // new values are then written here on purpose (the member sets, revisions and reads of the
    // log are part of what the hash folds in).
    let pinned: [(u64, u64); 3] = [
        (0, 0xe06f_d15a_b2db_4698),
        (1, 0x3094_9b5c_6a43_83e8),
        (2, 0x08f7_0c37_5770_c425),
    ];
    for (seed, trace) in pinned {
        let first = run_seed(seed, Bugs::none()).unwrap();
        let second = run_seed(seed, Bugs::none()).unwrap();
        assert_eq!(first.record.trace, second.record.trace, "seed {seed} twice");
        assert_eq!(
            first.record.trace, trace,
            "seed {seed} against its pinned hash"
        );
    }
    let other = run_seed(3, Bugs::none()).unwrap();
    assert!(pinned.iter().all(|(_, t)| *t != other.record.trace));
}

// REQ: OA-NOD-018
#[test]
fn without_faults_every_node_adopts_every_window_and_nothing_is_reported() {
    // Derivation: a plan with no faults is a quiet network, so 3, 4 and 5 members each adopt the
    // windows the feed makes, hold the same comparison checkpoints, and report no notice
    // besides their start phase; the checks (a) to (i) all pass.
    for members in 3..=5 {
        let plan = Plan {
            seed: 11,
            members,
            faults: Vec::new(),
        };
        let first = ToyScenario { seed: 11, crowd: 0 }.first_window();
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{members} members: {:?}",
            outcome.failures
        );
        for next in &outcome.record.next {
            assert!(*next >= first + REQUIRED_WINDOWS, "{members} members");
        }
    }
}

// REQ: OA-NOD-020
#[test]
fn the_landing_gate_seeds_pass_every_check() {
    // Derivation: the first 150 seeds, and the seeds that once found a fault in the protocol
    // (each named by what it found; the seeds of the growing member set are 56, 78, 143, 355,
    // 1100 and 3791: a member set not rebuilt after a restart, a summary no one backed, a
    // restarted node left in shadow behind the memory floor, and a silent member that held a
    // naming back for good): 435 a damaged disk forgotten after a truncation, 1377 and
    // 1152 and 3126 a stall after a damaged node was revoked, 1526 and 2785 a peer's checkpoint
    // lost with the unsynced tail, 1541 and 4710 an even split decided by a node's own
    // re-derived claim, 1957 a pull held up by a dead peer, 2119 replayed windows counted as
    // matches, 2544 a split that is not a fault. The faults are fixed in the protocol, so all pass.
    let mut seeds: Vec<u64> = (0..150).collect();
    seeds.extend([
        56, 77, 78, 109, 130, 143, 163, 198, 205, 228, 239, 273, 355, 435, 889, 1100, 1152, 1377,
        1526, 1541, 1957, 2119, 2544, 2785, 3126, 3791, 4710,
    ]);
    for seed in seeds {
        let outcome = run_seed(seed, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "seed {seed} fails; replay with `{}`: {:?}",
            replay_command(seed, Bugs::none(), &[]),
            outcome
                .failures
                .iter()
                .take(3)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        );
    }
}

/// The seed and check each planted bug is first found by, and a limit on how many seeds from
/// zero it takes (measured on 400 seeds; the four for a member that lies are measured with the liars of the plans of those seeds). Seeds below the first pass or fail on other checks.
const FOUND: [(&str, u64, char, u64); 15] = [
    ("publish-before-sync", 165, 'd', 400),
    ("trust-after-one-match", 2, 'f', 20),
    ("skip-fetched-hash-check", 2, 'g', 40),
    ("pick-side-in-split", 1, 'b', 20),
    ("peer-data-in-live-lane", 2, 'c', 20),
    ("no-relay", 3, 'e', 20),
    ("never-name", 5, 'b', 20),
    ("never-revise", 2, 'i', 20),
    ("shrink-revision", 2, 'd', 20),
    ("sets-ignored", 0, 'a', 20),
    ("first-summary-wins", 4, 'i', 20),
    ("trust-relay", 33, 'a', 40),
    ("ask-listers-only", 115, 'i', 400),
    ("wait-for-withholder", 264, 'b', 400),
    ("no-replay-budget", 80, 'k', 400),
];

// REQ: OA-NOD-021
#[test]
fn every_planted_bug_is_found_by_the_check_made_for_it_and_the_same_seed_passes_without_it() {
    // Derivation: each bug is a switch in the machine that makes it do what the check forbids
    // (never revising leaves two sides of a partition with different member sets for good (i);
    // a revision that drops a member publishes a cover that is not a superset of the one it
    // replaces (d); ignoring the member set compares checkpoints of different inputs and raises
    // an alarm with nothing wrong (a); sending before the sync
    // makes a node publish two checkpoints for a window after a crash (d); trusting after one
    // match is (f); accepting a fetched report unchecked leaves honest nodes unable to adopt (g; (a) when the comparison engine refuses the set and stops); choosing a side in an
    // even split names a node nobody may name (b); peer data in the live lane changes the live
    // checkpoint (c); not relaying leaves an equivocator unexposed (e); never naming leaves a
    // corrupted node unnamed (b); letting a revision follow another at once makes a node replay
    // more windows in a minute than its budget gives (k)). The seed below is the first one the check names, and every
    // seed from 0 up to it (up to the stated limit) is run without the bug and passes.
    assert_eq!(FOUND.len(), BUGS.len());
    for (name, seed, check, limit) in FOUND {
        let bug = bug_named(name).unwrap();
        let bugs = Bugs::none().with(bug);
        assert_eq!(bug_name(bug), name);
        assert!(seed < limit, "{name}");
        assert!(
            failed_checks(seed, bugs).contains(&check),
            "{name} at seed {seed}: {check}"
        );
        assert_eq!(
            failed_checks(seed, Bugs::none()),
            Vec::<char>::new(),
            "{name} seed {seed} without"
        );
    }
}

// REQ: OA-NOD-021
#[test]
fn the_cheaper_planted_bugs_are_found_within_their_stated_number_of_seeds() {
    // Derivation: the bugs with a limit of 40 seeds or fewer are searched from seed 0 up to the
    // limit; the first failing seed has to come at or before the one recorded, so the stated
    // limit is not a figure that rests on one lucky seed (the slower bug, publish-before-sync,
    // is measured by the after-landing job over 400 seeds).
    for (name, seed, check, limit) in FOUND {
        if limit > 40 {
            continue;
        }
        let bugs = Bugs::none().with(bug_named(name).unwrap());
        let found = (0..limit).find(|s| failed_checks(*s, bugs).contains(&check));
        assert!(
            found.is_some_and(|f| f <= seed),
            "{name}: first at {found:?}, recorded {seed}"
        );
    }
}

// REQ: OA-NOD-019
#[test]
fn a_failure_is_reduced_by_dropping_faults_and_replayed_by_one_command() {
    // Derivation: seed 1 with the bug that picks a side in a split fails check (b). The
    // reduction drops every fault whose absence still leaves (b) failing, so the reduced plan is
    // no larger than the seed's and still fails (b); the replay command names the seed, the bug
    // and the dropped faults, and running those gives the same trace as the reduced plan.
    let bugs = Bugs::none().with(Bug::PickSideInSplit);
    let full = Plan::generate(1);
    let (dropped, reduced) = shrink(1, bugs, 'b').unwrap();
    assert!(reduced.faults.len() < full.faults.len());
    assert_eq!(reduced.faults.len() + dropped.len(), full.faults.len());
    let again = run_plan(&reduced, bugs).unwrap();
    assert!(again.failures.iter().any(|f| f.check == 'b'));
    assert_eq!(full.without(&dropped).to_string(), reduced.to_string());
    let list: Vec<String> = dropped.iter().map(ToString::to_string).collect();
    assert_eq!(
        replay_command(1, bugs, &dropped),
        format!(
            "oa-node-sim replay 1 --bug pick-side-in-split --drop {}",
            list.join(",")
        )
    );
    assert_eq!(replay_command(7, Bugs::none(), &[]), "oa-node-sim replay 7");
}

// REQ: OA-NOD-019
#[test]
fn a_plan_prints_one_line_per_fault_and_is_the_same_for_a_seed() {
    // Derivation: the plan is the whole fault list, printed as a header (seed, members, count)
    // and a numbered line per fault; the plan of a seed is the same each time, and `without`
    // drops the faults at the given places and keeps the order of the rest.
    let plan = Plan::generate(2544);
    assert_eq!(plan.to_string(), Plan::generate(2544).to_string());
    let text = plan.to_string();
    assert!(text.starts_with(&format!(
        "seed 2544 members {} faults {}\n",
        plan.members,
        plan.faults.len()
    )));
    assert_eq!(text.lines().count(), plan.faults.len() + 1);
    assert!(text.contains("  [0] "));
    let rest = plan.without(&[0]);
    assert_eq!(rest.faults.len() + 1, plan.faults.len());
    assert_eq!(rest.faults.first(), plan.faults.get(1));
    assert_eq!(plan.without(&[]).faults, plan.faults);
}

fn dead_plan() -> Plan {
    Plan {
        seed: 21,
        members: 4,
        faults: vec![Fault::Dead { node: 3, at: 0 }],
    }
}

// REQ: OA-NOD-022
#[test]
fn a_member_dead_for_the_whole_run_does_not_stop_comparison() {
    // Derivation: node 3 never starts its work, so no node ever holds its summary. Each of the
    // other three waits `ABSENT_NS` (10 s) past the freeze of the first window for it and adopts
    // without it: the first window is adopted 10 s later (within a second below and two above
    // for the tick) than in a run with nobody missing, the longest lag stays within the stated
    // bound (the wait plus 20 s), every window is adopted, and the checks (a) to (i) pass. The
    // plan prints the dead node.
    assert_eq!(ABSENT_NS, 10_000_000_000);
    let plan = dead_plan();
    assert!(plan
        .to_string()
        .contains("dead n3 from 0 ms for the whole run"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.stats.cut_off_lag_ms <= CUT_OFF_LAG_MS);
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    let quiet = run_plan(
        &Plan {
            faults: Vec::new(),
            ..plan
        },
        Bugs::none(),
    )
    .unwrap();
    for node in 0..3 {
        let next = outcome.record.next.get(node).copied().unwrap();
        assert!(next >= first + REQUIRED_WINDOWS);
        let with = outcome.record.adopts.get(&(node, first)).copied().unwrap();
        let without = quiet.record.adopts.get(&(node, first)).copied().unwrap();
        let wait = ABSENT_NS / 1_000_000;
        assert!(
            with >= without + wait - 1_000 && with <= without + wait + 2_000,
            "node {node}: adopted at {with} ms, {without} ms with nobody missing"
        );
    }
    assert_eq!(
        outcome.stats.deep_sessions, 0,
        "nothing here is older than memory"
    );
}

// REQ: OA-NOD-022
#[test]
fn a_node_that_never_revises_is_left_apart_after_a_partition_and_one_that_revises_is_not() {
    // Derivation: nodes 2 and 3 are cut off from 0 and 1 for 30 s. Each side adopts its windows
    // without the other (sets of two of four members), and when the partition ends the late
    // summaries make every node revise to the set of four: check (i) holds, and the run counted
    // revisions. With the planted bug no node revises, the two sides keep different sets
    // for good, and (i) fails.
    let plan = Plan {
        seed: 143,
        members: 4,
        faults: vec![Fault::Partition {
            side: 0b1100,
            from: 13_488,
            to: 45_989,
        }],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.stats.revisions >= 4);
    let broken = run_plan(&plan, Bugs::none().with(Bug::NeverRevise)).unwrap();
    assert!(broken.failures.iter().any(|f| f.check == 'i'));
}

// REQ: OA-NOD-023
#[test]
fn a_partition_longer_than_memory_is_made_up_from_the_log() {
    // Derivation: the toy nodes keep six windows (30 s) in memory; a partition of 90 s leaves
    // the sides with different sets for windows far older than that. After it ends each node
    // reads its log, goes back to the start and adopts again with the union, so all healthy
    // nodes end with the same cover (check (i)), and the run counted a deep rebuild.
    let plan = Plan {
        seed: 5,
        members: 4,
        faults: vec![Fault::Partition {
            side: 0b0011,
            from: 15_000,
            to: 105_000,
        }],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(
        outcome.stats.deep_sessions >= 4,
        "{}",
        outcome.stats.deep_sessions
    );
}

// REQ: OA-NOD-025
#[test]
fn an_honest_member_after_a_real_partition_heals_at_the_present_speed_each_time() {
    // Derivation: two partitions of 90 s, the second beginning 20 s after the first ends (15 to
    // 105 s, then 125 to 215 s). Each heal leaves the sides with different sets for windows
    // older than the six the toy keeps, so each makes the nodes read their logs and go back to
    // the start; what the first read brought (a revision back to the start of the lane) is
    // what forgives the members it was for, so the second heal is read at once and not after
    // the 80 ticks of a member that made the node read for nothing. The check of (g) and (i)
    // passes, every node reads at least once for each heal (deep sessions: 8, two for each of
    // four nodes, and none more than two reads of one node).
    let plan = Plan {
        seed: 6,
        members: 4,
        faults: vec![
            Fault::Partition {
                side: 0b0011,
                from: 15_000,
                to: 105_000,
            },
            Fault::Partition {
                side: 0b0011,
                from: 125_000,
                to: 215_000,
            },
        ],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.stats.deep_sessions, 8);
    assert_eq!(outcome.stats.log_reads, 2);
}

// REQ: OA-NOD-022
#[test]
fn covers_compare_by_what_each_window_holds_and_a_revision_is_larger() {
    // Derivation: a cover is the set of members of each window up to the checkpoint's own. Two
    // covers with the same masks are equal; one that holds every member of the other and more
    // is larger; one that is larger in one window and smaller in another crosses; covers of
    // different length cross (they are not of the same inputs). The weight counts the
    // member-windows, so a revision, which only adds members, always raises it.
    let a = Cover::of_masks(&[0b011, 0b111]);
    assert_eq!(
        a.relation(&Cover::of_masks(&[0b011, 0b111])),
        Relation::Equal
    );
    assert_eq!(
        a.relation(&Cover::of_masks(&[0b001, 0b111])),
        Relation::Over
    );
    assert_eq!(
        a.relation(&Cover::of_masks(&[0b111, 0b111])),
        Relation::Under
    );
    assert_eq!(
        a.relation(&Cover::of_masks(&[0b001, 0b1111])),
        Relation::Cross
    );
    assert_eq!(a.relation(&Cover::of_masks(&[0b011])), Relation::Cross);
    assert_eq!(a.weight(), 5);
    assert!(Cover::of_masks(&[0b111, 0b111]).weight() > a.weight());
}

// REQ: OA-NOD-022
#[test]
fn checkpoints_of_different_member_sets_raise_no_alarm_and_the_planted_bug_raises_one() {
    // Derivation: the plan has no compute fault, but nodes 2 and 3 are cut off for 30 s, so
    // the sides compute over different sets for a while. Checkpoints of different sets differ in
    // state and must never be compared as equal: with the bug (the set ignored) check (a) fails;
    // without it nothing is named.
    let plan = Plan {
        seed: 143,
        members: 4,
        faults: vec![Fault::Partition {
            side: 0b1100,
            from: 13_488,
            to: 45_989,
        }],
    };
    assert!(run_plan(&plan, Bugs::none()).unwrap().failures.is_empty());
    let broken = run_plan(&plan, Bugs::none().with(Bug::SetsIgnored)).unwrap();
    assert!(broken.failures.iter().any(|f| f.check == 'a'));
}

// REQ: OA-NOD-024
#[test]
fn the_member_set_model_has_its_weakened_variants_and_the_script_runs_each_of_them() {
    // Derivation: the model is checked by TLC through `tools/check_node_model.sh`, which needs
    // Java and is run by the node-model job and the landing pregate. This test keeps the pieces
    // from drifting apart without it: the model has one passing configuration with every
    // weakening off, and four weakened ones that each switch exactly one weakening on, and the
    // script runs all five (and expects the weakened ones to fail). Removing a variant, or one
    // that turns on a second weakening, fails here.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tla = root.join("docs/tla");
    let script = std::fs::read_to_string(root.join("tools/check_node_model.sh")).unwrap();
    let flags = [
        "CompareAnySet",
        "ShrinkRevision",
        "RepublishSameSet",
        "NeverRevise",
    ];
    let strong = std::fs::read_to_string(tla.join("NodeSets.cfg")).unwrap();
    for flag in flags {
        assert!(strong.contains(&format!("{flag} = FALSE")), "{flag}");
    }
    assert!(script.contains("NodeSets.cfg"));
    for (name, flag) in [
        ("NodeSets_WeakCompare", "CompareAnySet"),
        ("NodeSets_WeakShrink", "ShrinkRevision"),
        ("NodeSets_WeakRepublish", "RepublishSameSet"),
        ("NodeSets_WeakNoRevise", "NeverRevise"),
    ] {
        let cfg = std::fs::read_to_string(tla.join(format!("{name}.cfg"))).unwrap();
        for other in flags {
            let want = if other == flag { "TRUE" } else { "FALSE" };
            assert!(
                cfg.contains(&format!("{other} = {want}")),
                "{name}: {other}"
            );
        }
        assert!(
            script.contains(&format!("{name}.cfg")),
            "{name} in the script"
        );
    }
    assert!(std::fs::read_to_string(tla.join("NodeSets.tla"))
        .unwrap()
        .contains("MODULE NodeSets"));
}

// REQ: OA-NOD-025
#[test]
fn the_model_of_a_member_that_signs_two_summaries_has_its_weakened_variants_in_the_script() {
    // Derivation: the lying member of the model is on only in `NodeSets_Liar*.cfg` (TwoFaced),
    // and the three configurations differ in one switch each: the passing one has the VOID rule
    // and the exchange of what nodes hold, `NoVoid` keeps the first summary, `NoExchange` never
    // passes anything on; the script runs all three, expects a deadlock (nodes with different
    // values for the member for ever) from the two weakened ones, and the reachability of VOID.
    // The ordinary configurations have the lie off. A variant dropped, or one with two switches
    // on, fails here.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tla = root.join("docs/tla");
    let script = std::fs::read_to_string(root.join("tools/check_node_model.sh")).unwrap();
    for (name, void, exchange) in [
        ("NodeSets_Liar", "FALSE", "FALSE"),
        ("NodeSets_LiarNoVoid", "TRUE", "FALSE"),
        ("NodeSets_LiarNoExchange", "FALSE", "TRUE"),
    ] {
        let cfg = std::fs::read_to_string(tla.join(format!("{name}.cfg"))).unwrap();
        assert!(cfg.contains("TwoFaced = TRUE"), "{name}");
        assert!(cfg.contains(&format!("NoVoid = {void}")), "{name}");
        assert!(cfg.contains(&format!("NoExchange = {exchange}")), "{name}");
        assert!(cfg.contains("HonestNeverVoid"), "{name}");
        assert!(script.contains(&format!("{name}.cfg")), "{name} in script");
    }
    for plain in [
        "NodeSets",
        "NodeSets_WeakCompare",
        "NodeSets_WeakShrink",
        "NodeSets_WeakRepublish",
        "NodeSets_WeakNoRevise",
    ] {
        let cfg = std::fs::read_to_string(tla.join(format!("{plain}.cfg"))).unwrap();
        assert!(cfg.contains("TwoFaced = FALSE"), "{plain}");
    }
    assert!(script.contains("NeverVoid"));
    assert!(script.contains("deadlock NodeSets"));
}

fn lying_plan(members: usize, faults: Vec<Fault>) -> Plan {
    Plan {
        seed: 77,
        members,
        faults,
    }
}

fn voided_by_healthy(outcome: &oa_node_check::sim::run::Outcome, member: usize) -> usize {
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

// REQ: OA-NOD-025
#[test]
fn a_member_that_sends_two_summaries_for_the_whole_run_is_voided_and_the_others_still_agree() {
    // Derivation: member 1 of four sends the odd peers (3) a summary with one more report than
    // it sends the even ones (0 and 2), for every window from 5 s to the end of the run. Without
    // the VOID rule (the first summary is kept) nodes 0 and 3 hold equal covers and different
    // inputs for ever and check (i) fails; with it every honest node ends with the member void
    // for the windows, publishes the notice, and the checks (a) to (j) pass.
    let plan = lying_plan(
        4,
        vec![Fault::TwoSummaries {
            node: 1,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    assert!(plan
        .to_string()
        .contains("two summaries n1 from 5000 ms for the whole run"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(voided_by_healthy(&outcome, 1), 3);
    let bugs = Bugs::none().with(Bug::FirstSummaryWins);
    let broken = run_plan(&plan, bugs).unwrap();
    assert!(
        broken.failures.iter().any(|f| f.check == 'i'),
        "{:?}",
        broken.failures
    );
}

// REQ: OA-NOD-026
#[test]
fn a_member_that_forges_another_members_summary_and_checkpoint_accuses_nobody() {
    // Derivation: member 1 sends every second a summary in node 0's name tagged by itself and a
    // relay of node 0's own checkpoint with its state changed under node 0's real tag for the
    // unchanged one. Neither verifies as node 0's: both are dropped and counted, no honest node
    // accuses node 0 of equivocation or of a fault, and checks (a) to (j) pass. With the bug that
    // takes a relayed claim on the relayer's word the altered checkpoint is kept next to the real
    // one and node 0 is accused of equivocation: check (a) fails.
    let plan = lying_plan(
        4,
        vec![Fault::ForgedRelay {
            node: 1,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let bugs = Bugs::none().with(Bug::TrustRelay);
    let broken = run_plan(&plan, bugs).unwrap();
    assert!(
        broken.failures.iter().any(|f| f.check == 'a'),
        "{:?}",
        broken.failures
    );
}

// REQ: OA-NOD-027
#[test]
fn a_member_that_lists_a_report_of_another_window_is_voided_and_no_honest_node_stops() {
    // Derivation: member 1 lists, in every summary, a report whose measurement time is three
    // windows later and serves it to anyone who asks. An honest node that took it into the set
    // would be refused by its lane (`WrongWindow`) and stop; with the report as proof, every honest
    // node voids member 1 for the window instead, and none is `Stuck`: the checks, which include
    // that none stops (a), pass.
    let plan = lying_plan(
        4,
        vec![Fault::WrongWindowReport {
            node: 1,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(voided_by_healthy(&outcome, 1), 3);
    for (node, phase) in outcome.record.phases.iter().enumerate() {
        if node != 1 {
            assert_ne!(*phase, Phase::Stuck, "n{node}");
        }
    }
}

// REQ: OA-NOD-029
#[test]
fn a_member_that_gives_a_report_to_one_peer_only_does_not_leave_the_others_behind() {
    // Derivation: member 1 lists a report in each summary and serves it to node 0 only. Nodes 2
    // and 3 lack it; the lister does not answer them, but node 0's checkpoint covers member 1
    // and node 0 holds the report, so they ask node 0 and adopt it. Without that (the lister
    // only is asked) node 0 has the larger cover for ever and check (i) fails.
    let plan = lying_plan(
        4,
        vec![Fault::PartialReports {
            node: 1,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let bugs = Bugs::none().with(Bug::AskListersOnly);
    let broken = run_plan(&plan, bugs).unwrap();
    assert!(
        broken.failures.iter().any(|f| f.check == 'i'),
        "{:?}",
        broken.failures
    );
}

// REQ: OA-NOD-030
#[test]
fn a_member_that_withholds_its_checkpoint_does_not_stop_a_compute_fault_being_named() {
    // Derivation: node 3 of five has a compute fault from the start and node 4 sends no
    // comparison checkpoint and everything else. Three honest nodes agree, one differs, and one
    // member is unknown. A rule that waits for every unknown member names nobody; with the stated
    // timeout (30 ticks after the node's own checkpoint went out) the withholder stops counting
    // and node 3 is named within the bound of 60 s, by each honest node; the held-back naming is
    // published as a disagreement meanwhile. With the bug (wait for the withholder) check (b)
    // fails.
    let plan = lying_plan(
        5,
        vec![
            Fault::Compute { node: 3, from: 0 },
            Fault::WithholdClaim {
                node: 4,
                from: 5_000,
                to: WHOLE_RUN,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(!outcome.stats.named_after_ms.is_empty());
    assert!(outcome
        .stats
        .named_after_ms
        .iter()
        .all(|t| *t <= NAME_BOUND_MS));
    // The naming held back is said at once and the name comes about 30 s later: for some node and
    // window the disagreement is published at least 20 s before the compute fault.
    let said_first = outcome.record.notices.iter().any(|(t_disagree, node, n)| {
        let Notice::Disagree { lane, window } = n else {
            return false;
        };
        outcome.record.notices.iter().any(|(t_named, other, m)| {
            other == node
                && matches!(m, Notice::Compute { lane: l, window: w, .. } if l == lane && w == window)
                && *t_named >= t_disagree + 20_000
        })
    });
    assert!(said_first, "the held-back naming is said before it is made");
    let bugs = Bugs::none().with(Bug::WaitForWithholder);
    let broken = run_plan(&plan, bugs).unwrap();
    assert!(
        broken.failures.iter().any(|f| f.check == 'b'),
        "{:?}",
        broken.failures
    );
}

// REQ: OA-NOD-028
#[test]
fn a_member_that_floods_does_not_make_a_healthy_log_grow_past_a_fixed_size() {
    // Derivation: member 2 of four sends every peer, every second, a summary of a window far
    // ahead, a summary of 5,000 leaves (above the toy's 64), eight different checkpoints for one
    // window, and a valid summary of 32 to 63 reports for each of eight windows inside the
    // bounds, for the whole run. The first two are outside a bound, the third one claim too
    // many; the last are kept as far as the member's buckets allow: 16 summaries at once and
    // one a window period after, 34,048 bytes and 426 a tick of the toy. What a healthy node
    // writes to its log of them is at most what its two buckets let in over the 250 s of the
    // run, so its log is at most that above the log of a run with no lie, and below the ceiling
    // of check (j); what it holds of member 2 is within the buckets, which check (j) also
    // states.
    let plan = lying_plan(
        4,
        vec![Fault::Flood {
            node: 2,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let quiet = run_plan(&lying_plan(4, Vec::new()), Bugs::none()).unwrap();
    assert!(outcome.stats.log_bytes <= LOG_CEILING);
    let (burst, refill) = summary_budget(<ToyEngine as Engine>::MAX_ITEMS);
    let run_ticks = 250;
    let in_all = 2 * (burst + refill * run_ticks);
    assert!(
        outcome.stats.held_bytes <= in_all,
        "{} held",
        outcome.stats.held_bytes
    );
    assert!(
        outcome.stats.log_bytes <= quiet.stats.log_bytes + in_all,
        "{} against {} and {in_all}",
        outcome.stats.log_bytes,
        quiet.stats.log_bytes
    );
}

// REQ: OA-NOD-028
#[test]
fn a_member_that_floods_valid_summaries_does_not_keep_honest_nodes_apart() {
    // Derivation: member 4 of five signs, for each window in the bounds, one valid summary of 32
    // to 63 reports it serves when asked (in half the windows a second one report longer, for
    // the peers of odd number), eight windows a second to the peers in a different order for
    // each window, from 5 s to the end of the run; member 0 computes wrong. The three
    // healthy nodes each hold what the budget lets them keep of member 4, and which windows
    // those are depends on what reached each of them first. Check (m) requires that, for each
    // window ready 5 s after the flood began, the three hold the same member set and the same
    // checkpoint within `FLOOD_LAG_MS` of its being ready, and name member 0.
    let plan = lying_plan(
        5,
        vec![
            Fault::Compute { node: 0, from: 0 },
            Fault::Flood {
                node: 4,
                from: 5_000,
                to: WHOLE_RUN,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_inflates_its_cover_makes_a_node_read_its_log_twice_in_a_run_not_three_times() {
    // Derivation: member 2 of four signs, for the whole run, claims whose cover says member 0
    // is void for the first window, which nobody can show, so the claims want a window older
    // than memory for ever. A node reads its log at the first sight of it (the first read is not
    // held against the member); the read brings nothing, so the next is 140 ticks after the
    // first (60 of the session, 20 of cooldown that the doubled wait of 80 replaces), then
    // 220 more: in the 250 s of the run a healthy node reads twice, where an 80 s cadence reads
    // three times. Check (l), which says no healthy node reads again within 126 s of a read
    // that brought nothing for the same member, passes, and a healthy node never reads more
    // than twice.
    let plan = lying_plan(
        4,
        vec![Fault::InflatedCover {
            node: 2,
            from: 1_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.stats.log_reads >= 1, "the lie made no node read");
    assert!(
        outcome.stats.log_reads <= 2,
        "{} reads",
        outcome.stats.log_reads
    );
}

// REQ: OA-NOD-023
#[test]
fn summaries_dripped_one_a_second_replay_no_more_than_the_budget_gives_and_all_nodes_agree() {
    // Derivation: member 3 of five gives every window a report of its own and keeps back a
    // second summary of it (different, so that it makes the member void) from 5 s to 113 s,
    // then releases one a second to each peer, the oldest the peer still accepts first. The
    // peers keep 40 windows: about 20 windows are waiting, each makes a peer void member 3 for
    // one window and go back to it, 20 down to 1 windows of replay. Unbudgeted that is about
    // 230 windows replayed in 20 s at each healthy node; the toy replays 2 windows a tick, so
    // a minute allows 120 (and a tenth for clocks) beside the largest revision, and the peers
    // that replay at the budget end with the same sets (checks (g) to (i)). With the planted bug
    // that lets a revision follow another at once, check (k) fails.
    let plan = lying_plan(
        5,
        vec![Fault::DripSummaries {
            node: 3,
            from: 5_000,
            to: 113_000,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let allowed = REPLAY_SPAN_MS / 1_000 * <ToyEngine as Engine>::REPLAY_WINDOWS_PER_TICK;
    assert!(outcome.stats.replayed >= 20, "{}", outcome.stats.replayed);
    assert!(outcome.stats.replayed <= allowed * 11 / 10);
    let broken = run_plan(&plan, Bugs::none().with(Bug::NoReplayBudget)).unwrap();
    assert!(
        broken.failures.iter().any(|f| f.check == 'k'),
        "{:?}",
        broken.failures
    );
    assert!(broken.stats.replayed > allowed * 11 / 10);
}

// REQ: OA-NOD-028
#[test]
fn a_window_larger_than_the_cap_at_honest_nodes_names_voids_and_stops_nobody() {
    // Derivation: each cutoff has 20 reports more than the three it has at most (about 110 in a
    // window against the toy's cap of 64 reports a window). A node holds the first 64 that reach
    // it and counts the rest, so nodes 1 and 2, which lose 30 and 20 in a hundred of the feed's
    // reports, each hold another 64 of the window. The summary each lists is of at most 64
    // reports, so none is refused as too large; each asks the others for what it lacks and
    // adopts the union, which is above the cap, as the lane's `adopt` does (it takes the whole
    // set it is given). Nobody is named for a compute fault, voided, or stopped, all four hold
    // the same checkpoint, and a window of more than 64 reports was adopted.
    let plan = Plan {
        seed: 5,
        members: 4,
        faults: vec![
            Fault::FeedLoss {
                node: 1,
                from: 0,
                to: 220_000,
                permille: 300,
                salt: 1,
            },
            Fault::FeedLoss {
                node: 2,
                from: 0,
                to: 220_000,
                permille: 200,
                salt: 2,
            },
        ],
    };
    let outcome = run_crowded(&plan, Bugs::none(), 20).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(!outcome.record.notices.iter().any(|(_, _, n)| matches!(
        n,
        Notice::Compute { .. } | Notice::Voided { .. } | Notice::Stuck(_)
    )));
    let largest = outcome
        .record
        .published
        .iter()
        .filter(|((_, lane, _), _)| *lane == LaneKind::Compare)
        .flat_map(|(_, pubs)| pubs.iter())
        .map(|p| p.body.window.end - p.body.window.first)
        .max()
        .unwrap();
    assert!(
        largest > <ToyEngine as Engine>::MAX_ITEMS as u64,
        "{largest}"
    );
}

// REQ: OA-NOD-030
#[test]
fn a_restarted_node_gives_up_waiting_for_a_member_that_gives_no_claim_after_the_restart_wait() {
    // Derivation: seed 4710 failed (b) once the flood of a member signed valid summaries. Of
    // four members, 3 floods (its checkpoint is of a set no honest node has, so it is a member
    // whose claim a naming is held back for), 0 computes wrong from 18.3 s and crashes at 21.2 s
    // for 13.8 s, and 2 crashes at 25.1 s for 10 s. Node 2 had held the naming of node 0 back
    // for 4 s when it crashed; the claims it sent before are not sent again after a restart, so
    // the 30 ticks it waits for a member that gives no claim had no start, and it held the
    // naming back for ever. They now start at the restart and last `RESTART_WAIT_TICKS` (10),
    // short enough that the window, which the toy's memory of 6 windows (30 s) drops at 47 s, is
    // still held when they end. Nodes 1 and 2 both name node 0.
    let plan = Plan::generate(4710).without(&[0, 1, 2, 4, 7, 8, 9]);
    let text = plan.to_string();
    assert!(text.contains("crash n2 at 25121 ms"));
    assert!(text.contains("compute fault n0 from 18287 ms"));
    assert!(text.contains("flood n3 from 12147 ms"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(
        outcome.stats.named_after_ms.len(),
        2,
        "nodes 1 and 2 name node 0"
    );
}

// REQ: OA-NOD-028
#[test]
fn a_flood_of_valid_summaries_in_a_run_that_keeps_forty_windows_does_not_keep_nodes_apart() {
    // Derivation: the plan of seed 188 less its other faults: member 2 floods from 20 s to the
    // end and drips summaries from 4.5 s to 105 s, so the nodes keep 40 windows (the drip plan's
    // memory) and the bounds allow a summary for each of 3 * 40 + 2 windows, far more than the
    // 16 a bucket holds. Without a limit on how far ahead of its own window a node keeps a
    // summary of a peer, each node kept the 16 that reached it first, the nodes held different
    // member sets of the same windows (check (i): 24 and 25 member-windows) and compared no two
    // of them. A summary for a window more than `SUMMARY_AHEAD_WINDOWS` (4) ahead is not kept and
    // not charged, and is asked for when the node comes to the window; all pass.
    let plan = Plan::generate(188).without(&[0, 1, 2, 3]);
    let text = plan.to_string();
    assert!(text.contains("flood n2 from 19965 ms"));
    assert!(text.contains("dripped summaries n2 from 4484 ms"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-030
#[test]
fn a_member_that_is_void_for_a_window_does_not_hold_a_naming_back_for_ever() {
    // Derivation: seed 510 of the first 800 failed (b): member 0 lies the whole run (a report of
    // another window in each summary, so every honest node voids it for every window, and a
    // second summary kept back and dripped), and member 2 has a bit flip in its state at 40.8 s.
    // Nodes 1 and 3 hold the same checkpoint of the same inputs against node 2's, which is two
    // against one, but they waited for member 0 as one whose claim could still join: its claim
    // (made for a set that has it in) is below theirs for ever, since its own node never voids
    // itself. The naming of node 2 was held back for good and said as a disagreement. A member
    // void for the window is not waited for, so node 2 is named within the bound. The plan is
    // the seed's with the faults that did not matter dropped.
    let plan = Plan::generate(510).without(&[0, 1, 3, 4, 5, 6, 8, 9, 10, 11]);
    assert_eq!(plan.faults.len(), 4);
    assert!(plan
        .to_string()
        .contains("memory bit flip n2 at 40809 ms in State"));
    assert!(plan.to_string().contains("report of another window n0"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.stats.named_after_ms.len(), 2, "n1 and n3 name n2");
}

// REQ: OA-NOD-030
#[test]
fn a_node_is_not_named_on_part_of_a_group_while_the_members_are_revising() {
    // Derivation: seed 929 of the first 1,600 failed (b) once a void member was no longer waited
    // for. Of five members, 0 and 1 compute wrong the same way and 2 and 4 right (two claims
    // with two holders each: a split, which nobody decides), and member 3 drips summaries, so the
    // others learn that it is void for one window after another and revise, each at its own
    // time. Node 0, with its claim and node 1's against node 2's, took node 4's, which was
    // ahead of it (another set), for one that could not join, and named node 2. A member ahead
    // is waited for as a member behind is, for `WITHHOLD_TICKS` from the first time the node
    // sent the claim of the set it has now; the node revises, node 4's claim joins, the answer
    // is the split, and nobody is named.
    let plan = Plan::generate(929).without(&[0, 1, 3]);
    assert_eq!(plan.faults.len(), 4);
    let text = plan.to_string();
    assert!(text.contains("compute fault n1 from 0 ms"));
    assert!(text.contains("compute fault n0 from 0 ms"));
    assert!(text.contains("dripped summaries n3"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome.stats.named_after_ms.is_empty());
    assert_eq!(outcome.stats.splits, 1);
}

// REQ: OA-NOD-020
#[test]
fn a_naming_that_was_right_when_made_is_not_failed_by_a_split_that_came_after() {
    // Derivation: seed 5482 of the sweep failed (b). Of five members, 0 computes wrong from
    // 25.4 s, and 3 from 47.1 s; member 2 drips summaries, so the others learn that it is void
    // for window 358938003 late and revise it. At 56 s, 30 ticks after they first sent their
    // claims, nodes 0, 1, 3 and 4 named member 0 with three claims (1, 3, 4) against one, which
    // is right. Node 3 then replayed the window with its faulty engine and published the same
    // wrong state as member 0, so in what was finally published the window is two claims with
    // two nodes each. The check judged the naming by that final state; it judges it by the
    // claims published up to the time of the naming. The window is still a split at the end,
    // and a healthy node says so.
    let plan = Plan::generate(5482).without(&[0, 1, 3, 5, 6, 7, 8]);
    let text = plan.to_string();
    assert!(text.contains("compute fault n0 from 25444 ms"));
    assert!(text.contains("compute fault n3 from 47070 ms"));
    assert!(text.contains("dripped summaries n2"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.stats.splits, 1);
}

// REQ: OA-NOD-025
#[test]
fn the_generator_makes_at_most_one_lying_member_and_never_one_that_is_otherwise_faulty() {
    // Derivation: over the first 600 seeds no plan has two members that lie (an equivocator is
    // one), none has a liar that also has a compute fault, a flip, a damaging disk or a death,
    // each of the eight lies appears in some plan, and about a third of the plans have a liar
    // (between 15% and 45%, a wide band for 600 draws of p = 0.25 and then 0.12 for a liar of
    // the last two kinds).
    let mut seen = [0usize; 8];
    let mut with_liar = 0;
    for seed in 0..600 {
        let plan = Plan::generate(seed);
        let liars = plan.liars();
        let mut all = liars.clone();
        all.extend(plan.equivocators());
        all.sort_unstable();
        all.dedup();
        assert!(all.len() <= 1, "seed {seed}");
        let bad: Vec<usize> = plan
            .compute_nodes()
            .into_iter()
            .chain(plan.state_flip_nodes())
            .chain(plan.disk_flip_nodes())
            .chain(plan.dead_nodes().into_iter().map(|(n, _)| n))
            .collect();
        assert!(liars.iter().all(|l| !bad.contains(l)), "seed {seed}");
        if !liars.is_empty() {
            with_liar += 1;
        }
        for f in &plan.faults {
            let at = match f {
                Fault::TwoSummaries { .. } => 0,
                Fault::ForgedRelay { .. } => 1,
                Fault::WrongWindowReport { .. } => 2,
                Fault::PartialReports { .. } => 3,
                Fault::WithholdClaim { .. } => 4,
                Fault::Flood { .. } => 5,
                Fault::InflatedCover { .. } => 6,
                Fault::DripSummaries { .. } => 7,
                _ => continue,
            };
            seen[at] += 1;
        }
    }
    assert!(seen.iter().all(|n| *n > 0), "{seen:?}");
    assert!((90..=270).contains(&with_liar), "{with_liar} of 600");
}

// REQ: OA-NOD-031
#[test]
fn a_cover_is_runs_and_a_day_with_a_hundred_healed_outages_is_a_few_bytes() {
    // Derivation: a day at 5 s a window is 17,280 windows. A member that is out for a stretch
    // leaves a run of windows without it; once its summaries come the windows are filled back in
    // (a revision), so the cover goes back to one run. A hundred outages healed leave one run
    // (20 bytes: a count of 4 bytes and two masks of 8); a hundred that are all still open at the
    // same time leave at most 201 runs (4,020 bytes, against the 138,240 bytes of 8 bytes a
    // window). The worst case is a cell that differs from its neighbours in every window: one run
    // a window, 20 bytes each, 345,600 bytes for the day (2.5 times the old fixed 8 bytes), which
    // a member can only make by being in and out on every window. The size of the encoding is
    // measured as the difference of the signed bytes of a claim with and without the cover.
    let size = |cover: &Cover| {
        let body = oa_record::CheckpointBody {
            origin: "n0".into(),
            size: 0,
            root: [0; 32],
            window: oa_record::Window {
                number: 0,
                first: 0,
                end: 0,
            },
            inputs: [0; 32],
            state: [0; 32],
        };
        claim_bytes(LaneKind::Compare, &body, cover).len()
            - claim_bytes(LaneKind::Compare, &body, &Cover::default()).len()
    };
    let day = 17_280u64;
    let mut cover = Cover::default();
    for _ in 0..day {
        cover.push(Cell::of(0b111));
    }
    assert_eq!(cover.len(), day);
    assert_eq!(cover.runs().len(), 1);
    assert_eq!(size(&cover), 20);
    let mut rng = Rng::new(5);
    let mut outages = Vec::new();
    for _ in 0..100 {
        let at = rng.below(day - 40);
        let len = rng.range(1, 30);
        outages.push((at, len));
        for w in at..at + len {
            cover.set(w, Cell::of(0b011));
        }
    }
    assert!(cover.runs().len() <= 201, "{} runs", cover.runs().len());
    assert!(size(&cover) <= 4_020);
    assert_eq!(cover.len(), day);
    for (at, len) in outages {
        for w in at..at + len {
            cover.set(w, Cell::of(0b111));
        }
    }
    assert_eq!(cover.runs().len(), 1);
    assert_eq!(size(&cover), 20);
    let mut worst = Cover::default();
    for w in 0..day {
        worst.push(Cell::of(if w % 2 == 0 { 0b111 } else { 0b011 }));
    }
    assert_eq!(worst.runs().len() as u64, day);
    assert_eq!(size(&worst) as u64, day * 20);
}

// REQ: OA-NOD-031
#[test]
fn the_relation_of_two_covers_by_runs_is_the_relation_window_by_window() {
    // Derivation: for covers made of random cells (each member nothing, present or void) with
    // runs of random length, the relation computed over runs equals the one computed for each
    // window on its own: Under if no window of the first is above the second's and one of the
    // second's is above the first's, and so on; and a cover made by raising cells (a revision)
    // is never equal or below the one it came from, and its weight is larger.
    let mut rng = Rng::new(11);
    let cell = |rng: &mut Rng| {
        let mut c = Cell::default();
        for m in 0..3 {
            match rng.below(3) {
                1 => c.present |= 1 << m,
                2 => c.void |= 1 << m,
                _ => {}
            }
        }
        c
    };
    let value = |c: Cell, m: usize| {
        if c.void >> m & 1 == 1 {
            2
        } else {
            c.present >> m & 1
        }
    };
    for _ in 0..400 {
        let len = rng.range(1, 40);
        let (mut a, mut b) = (Cover::default(), Cover::default());
        let (mut ca, mut cb) = (Vec::new(), Vec::new());
        let mut w = 0;
        while w < len {
            let run = rng.range(1, 6).min(len - w);
            let (x, y) = (
                cell(&mut rng),
                if rng.below(3) == 0 {
                    cell(&mut rng)
                } else {
                    Cell::default()
                },
            );
            let y = if rng.below(2) == 0 { x } else { y };
            for _ in 0..run {
                a.push(x);
                b.push(y);
                ca.push(x);
                cb.push(y);
            }
            w += run;
        }
        let (mut over, mut under) = (false, false);
        for (x, y) in ca.iter().zip(&cb) {
            for m in 0..3 {
                over |= value(*x, m) > value(*y, m);
                under |= value(*x, m) < value(*y, m);
            }
        }
        let want = match (under, over) {
            (false, false) => Relation::Equal,
            (true, false) => Relation::Under,
            (false, true) => Relation::Over,
            (true, true) => Relation::Cross,
        };
        assert_eq!(a.relation(&b), want, "{ca:?} against {cb:?}");
        if want == Relation::Over {
            assert!(a.weight() > b.weight(), "{ca:?} against {cb:?}");
        }
        assert_eq!(
            b.relation(&a),
            match want {
                Relation::Under => Relation::Over,
                Relation::Over => Relation::Under,
                other => other,
            }
        );
    }
}

// REQ: OA-NOD-030
#[test]
fn a_checkpoint_of_the_same_members_and_other_inputs_does_not_hold_a_naming_back_for_ever() {
    // Derivation: node 1 of five lists, in the summary it sends, a report that its own summary
    // does not hold, and serves it to node 0 only (the others ask node 0). The honest nodes
    // adopt the window with it; node 1's own checkpoint is built without it: the same members,
    // other inputs, so it never joins the group of the honest nodes and is not behind it. Node 4
    // has a compute fault from 22 s. Three honest nodes agree and one differs; a rule that
    // counts every member whose claim might still join would wait for node 1 for ever and name
    // nobody. With the timeout (30 ticks after the node's own checkpoint went out) node 1 stops
    // counting and node 4 is named within the bound, by every honest node.
    let plan = Plan {
        seed: 264,
        members: 5,
        faults: vec![
            Fault::Compute {
                node: 4,
                from: 21_966,
            },
            Fault::PartialReports {
                node: 1,
                from: 9_589,
                to: WHOLE_RUN,
            },
        ],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(outcome
        .stats
        .named_after_ms
        .iter()
        .all(|t| *t <= NAME_BOUND_MS));
    assert!(!outcome.stats.named_after_ms.is_empty());
}
