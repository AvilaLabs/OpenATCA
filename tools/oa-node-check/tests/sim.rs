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

use oa_node_check::machine::{Bug, Bugs, Cover, Relation, ABSENT_NS};
use oa_node_check::sim::check::{CUT_OFF_LAG_MS, REQUIRED_WINDOWS};
use oa_node_check::sim::plan::{Fault, Plan};
use oa_node_check::sim::rng::{mix, Rng};
use oa_node_check::sim::run::{
    bug_name, bug_named, replay_command, run_plan, run_seed, shrink, BUGS,
};
use oa_node_check::sim::toy::ToyScenario;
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
        (0, 0x60d7_877e_8f16_8c06),
        (1, 0xb1d7_46e5_7149_ce8a),
        (2, 0xa257_ac97_204d_7427),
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
        let first = ToyScenario { seed: 11 }.first_window();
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
/// zero it takes (measured on 400 seeds). Seeds below the first pass or fail on other checks.
const FOUND: [(&str, u64, char, u64); 10] = [
    ("publish-before-sync", 165, 'd', 400),
    ("trust-after-one-match", 2, 'f', 20),
    ("skip-fetched-hash-check", 20, 'g', 40),
    ("pick-side-in-split", 1, 'b', 20),
    ("peer-data-in-live-lane", 2, 'c', 20),
    ("no-relay", 3, 'e', 20),
    ("never-name", 5, 'b', 20),
    ("never-revise", 2, 'i', 20),
    ("shrink-revision", 2, 'd', 20),
    ("sets-ignored", 0, 'a', 20),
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
    // corrupted node unnamed (b)). The seed below is the first one the check names, and every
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
    let first = ToyScenario { seed: 21 }.first_window();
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

// REQ: OA-NOD-022
#[test]
fn covers_compare_by_what_each_window_holds_and_a_revision_is_larger() {
    // Derivation: a cover is the set of members of each window up to the checkpoint's own. Two
    // covers with the same masks are equal; one that holds every member of the other and more
    // is larger; one that is larger in one window and smaller in another crosses; covers of
    // different length cross (they are not of the same inputs). The weight counts the
    // member-windows, so a revision, which only adds members, always raises it.
    let a = Cover(vec![0b011, 0b111]);
    assert_eq!(a.relation(&Cover(vec![0b011, 0b111])), Relation::Equal);
    assert_eq!(a.relation(&Cover(vec![0b001, 0b111])), Relation::Over);
    assert_eq!(a.relation(&Cover(vec![0b111, 0b111])), Relation::Under);
    assert_eq!(a.relation(&Cover(vec![0b001, 0b1111])), Relation::Cross);
    assert_eq!(a.relation(&Cover(vec![0b011])), Relation::Cross);
    assert_eq!(a.weight(), 5);
    assert!(Cover(vec![0b111, 0b111]).weight() > a.weight());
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
