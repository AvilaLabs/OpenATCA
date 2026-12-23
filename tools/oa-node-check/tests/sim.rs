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

use oa_node_check::machine::store::{frame, frames};
use oa_node_check::machine::{
    claim_bytes, summary_budget, Bug, Bugs, Cell, Cover, Engine, LaneKind, Notice, Phase, Relation,
    ABSENT_NS, TAG_REVISE,
};
use oa_node_check::sim::check::{
    audit_bound_ms, check, check_i_later, check_m_later, check_r_later, flood_lag_ms,
    last_new_value, late_value_ms, nominal_ready_ms, Failure, Healing, CUT_OFF_LAG_MS, LOG_CEILING,
    NAME_BOUND_MS, PROMPT_MS, REQUIRED_WINDOWS, SETTLE_END_MS,
};
use oa_node_check::sim::plan::{Fault, Flip, Plan, Scope, Target, WHOLE_RUN};
use oa_node_check::sim::rng::{mix, Rng};
use oa_node_check::sim::run::{
    bug_name, bug_named, replay_command, run_crowded, run_plan, run_seed, shrink, BUGS,
};
use oa_node_check::sim::toy::{ToyEngine, ToyScenario};
use oa_node_check::sim::world::{Record, Scenario, World};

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
    // log are part of what the hash folds in). Seed 2 was re-pinned when a revision of more
    // windows than the lane adopts in a tick moved to a second lane: its revisions are notices
    // of each slice and come at other times; seeds 0 and 1 have none of that size and are as they were.
    // It was re-pinned again when the log came to be read by blocks of windows, by ranges: its reads
    // are of the ranges of a few blocks and not of the whole log. Seeds 1 and 2 were re-pinned
    // when the nodes came to audit a peer they hear again after a silence longer than their
    // memory (seed 1 after a cut-off of 62 s, seed 2 after crashes): the questions about digests
    // and their answers are messages of the trace, and an audit is a notice of it. Seed 0, with no
    // fault, has no audit and is as it was. Seed 2 was re-pinned when a node came to say how long it
    // does not read its log for a peer: the first difference is a `LogWait` of node 2 at 102.000 s.
    // And again when a restarted node came to sync what it read before it sends: the first difference is
    // the sync node 0 asks for at its restart at 57.355 s, and that sync alone gives the new value.
    let pinned: [(u64, u64); 3] = [
        (0, 0xe06f_d15a_b2db_4698),
        (1, 0xd47e_5087_a615_7d84),
        (2, 0x33f3_a30a_f4c6_81a6),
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
    // matches, 2544 a split that is not a fault, 19104341 check (f) counting a restarted node's
    // matches from the last adoption of each window, which a crash just after the trust moved to
    // the next run (a fault of the check), 28042496 check (e) expecting a node to expose a claim it
    // received 31 ms before a crash, which took the unsynced write with it (a fault of the check).
    // 28046513, 28048391 and 19301570 check (q) counting a claim that came to a healthy node after its
    // window had left the node's memory and that the node dropped as it came (a fault of the check).
    // 21211889 a node's own summary given before its sync, which a crash then took; 21006502 two
    // honest nodes that read their logs in turn and never together; 22100482 a read of the log that
    // brought a member and no report, counted as a read for nothing; 19404106 the reads of
    // both; 19806642 check (f) asking for a match whose checkpoint a crash kept from being
    // sent, and 23303639 the same for a window that left memory first; 20802067 and 21900924 check (m) holding a window to its bound while one before it, of a
    // disturbance, was still to be settled (faults of the checks). 24303065 an honest peer blamed for
    // a claim of a window that had left memory. 23112566 check (b) not counting the claim of a node
    // that stopped for good just after it named, and 23109341 check (o) counting a summary
    // the node refused as one it held (faults of the checks). 25604658 the summary given before its
    // sync again; 24110362 check (i) asking at the end of the run for a value of an old window that
    // a liar gave 30 s before it (a fault of the check). 26006358 an honest peer blamed for the
    // window a search was for, which was settled, as its claim of a later window differed. 26207371 a
    // revision that wrote a newer set of a window while its block was on its way from the log: the
    // older set was kept, the next change of the window was not replayed, and the record was wrong
    // for good; 26304473 the same, seen on main as two honest nodes that blamed each other. 26702339
    // an audit that waited for headers in a log its peer had shut, as 20802067: two healthy nodes were
    // apart for longer than check (m) gives; 26709258 check (i) asking at the end of the run, as 24110362.
    // 27400564 check (b) asking for a split that no healthy node could see (a fault of the check);
    // 26807362 check (b) as 23112566: a node named rightly on three of four claims, that stopped for
    // good 12 ms later.
    // 29307895 a replay that stood for good at a window whose reports a flipped bit had spoiled, so that
    // two healthy nodes held different members for good; 28611365 a member's bucket emptied by its
    // summaries of old windows, so that those of windows in memory were refused. 28907698 failed
    // check (m) before 9edbb84 landed.
    // 30501884 and 31306605 check (l) counting a read from its last block and not from its first.
    // 31351111 two healthy nodes that did not search for a difference while each audited other peers.
    // 31358051 check (m) counting a value from a summary that every node refuses, and 21903495 check
    // (i) the same (faults of the checks).
    // The faults are fixed, so all pass.
    let mut seeds: Vec<u64> = (0..150).collect();
    seeds.extend([
        56, 77, 78, 109, 130, 143, 163, 198, 205, 228, 239, 273, 355, 435, 889, 1100, 1152, 1377,
        1526, 1541, 1957, 2119, 2544, 2785, 3126, 3791, 4710, 19_104_341, 19_301_570, 28_042_496,
        28_046_513, 28_048_391, 19_404_106, 19_806_642, 20_802_067, 21_006_502, 21_211_889,
        21_900_924, 22_100_482, 23_303_639, 24_303_065, 23_109_341, 23_112_566, 24_110_362,
        25_604_658, 26_006_358, 26_207_371, 26_304_473, 26_702_339, 26_709_258, 26_807_362,
        27_400_564, 28_611_365, 28_907_698, 29_307_895, 30_501_884, 31_306_605, 31_351_111,
        31_358_051, 21_903_495,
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

// REQ: OA-NOD-021
#[test]
fn a_claim_a_crash_took_off_the_disk_is_not_demanded_of_the_node_and_one_it_kept_is() {
    // Derivation: seed 28042496 without its other faults has n0 give n1 and n2 different claims of
    // a window (n1 at 20,106 ms, n2 at 20,110 ms) and n1 crash at 20,137 ms, with the sync of the
    // write of the claim not done till 20,190 ms. The crash keeps 846 per mille of the unsynced
    // writes, which leaves out the newest, the claim: it is in `record.dropped`, n1 never held it,
    // and check (e) asks nothing of the pair (no equivocator is counted as exposed or not). With the
    // crash keeping all (1,000 per mille) the claim is on the disk at the restart and nothing is
    // in `record.dropped`: n1 holds it, check (e) counts the pair, and n1 and n2 expose n0. A rule
    // by the time between the receipt and the crash (a tick and the disk's latency) skips the
    // pair in both runs, counts no exposure in the second, and fails this test there.
    let plan = Plan::generate(28_042_496).without(&[0, 1, 4, 5, 6, 7]);
    let mut kept = plan.clone();
    for fault in &mut kept.faults {
        if let Fault::Crash { keep_permille, .. } = fault {
            *keep_permille = 1_000;
        }
    }
    let lost_claims = |outcome: &oa_node_check::sim::run::Outcome| {
        outcome
            .record
            .dropped
            .iter()
            .filter(|d| d.node == 1 && d.claim.is_some_and(|(member, ..)| member == 0))
            .count()
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert_eq!(lost_claims(&outcome), 1);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.stats.exposed + outcome.stats.never_met, 0);
    let outcome = run_plan(&kept, Bugs::none()).unwrap();
    assert_eq!(lost_claims(&outcome), 0);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.stats.exposed, 1);
}

/// The seed and check each planted bug is first found by, and a limit on how many seeds from
/// zero it takes (measured on 400 seeds; the four for a member that lies are measured with the liars of the plans of those seeds). Seeds below the first pass or fail on other checks.
const FOUND: [(&str, u64, char, u64); 23] = [
    ("publish-before-sync", 165, 'd', 400),
    ("trust-after-one-match", 2, 'f', 20),
    ("skip-fetched-hash-check", 17, 'g', 40),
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
    ("unheard-left-out", 1, 'a', 20),
    ("no-replay-budget", 16, 'k', 400),
    ("no-old-search", 87, 'n', 400),
    ("name-on-half", 1, 'a', 20),
    ("trust-after-eleven", 2, 'f', 20),
    ("matches-not-in-a-row", 64, 'f', 400),
    ("first-lane-waits", 80, 'o', 400),
    ("whole-log-read", 2, 'p', 20),
    ("no-audit", 7_000_302, 'q', 7_000_303),
    ("one-summary-bucket", 28_611_365, 'm', 28_611_366),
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
    // corrupted node unnamed (b); leaving the members not heard out of the list a majority is
    // counted of, or deciding a claim on half of it, names an honest node (a); trusting a restarted node at its eleventh match, or counting its twelve without the row, is (f); a replay that adopts all its windows in one tick makes a node adopt
    // more windows in a tick than its budget gives (k), and a revision whose first lane waits for the replay in the second makes a node adopt a window seconds after it would have (o), and a read of the whole log, a block after another, makes a node hold more of its log than the blocks a session may hold (p); not searching for a difference older than
    // memory leaves two nodes that held two summaries of a window on the two sides of a cut-off
    // with equal covers and records that differ for good (n)). The seed below is the first one the check names, and every
    // seed from 0 up to it (up to the stated limit) is run without the bug and passes.
    // The one bug that no seed finds by itself has the test after this one.
    let without: Vec<&str> = BUGS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| FOUND.iter().all(|(found, ..)| found != name))
        .collect();
    assert_eq!(without, ["budget-stays-empty"]);
    assert_eq!(FOUND.len() + 1, BUGS.len());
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

// REQ: OA-NOD-020
// REQ: OA-NOD-021
#[test]
fn check_m_finds_a_member_that_is_refused_for_good_once_it_ran_out_of_its_budget() {
    // Derivation: in seed 23109341 node 4 runs out of its budget at node 1 when all its summaries are
    // charged to one bucket (the planted bug `one-summary-bucket`), and is refused till the bucket has
    // filled for it: the run passes. With `budget-stays-empty` too it never fills, node 1 holds
    // another set than its peers for good, and check (m) says so. With two buckets no seed runs
    // out (1,595 plans with a flood and a cut-off, seeds 31,000,000 to 31,089,999), so the bug by
    // itself is found by `a_member_that_ran_out_of_its_budget_is_taken_again_once_the_bucket_fills`.
    let one = Bugs::none().with(Bug::OneSummaryBucket);
    assert_eq!(failed_checks(23_109_341, one), Vec::<char>::new());
    let shut = one.with(Bug::BudgetStaysEmpty);
    assert!(failed_checks(23_109_341, shut).contains(&'m'));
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
    // The run gone on with to 500 s has them apart still, which is check (r).
    assert!(broken.failures.iter().any(|f| f.check == 'r'));
}

/// The plan with the crashes of `node` at another time.
fn crash_moved(plan: &Plan, node: usize, to: u64) -> Plan {
    let mut plan = plan.clone();
    for fault in &mut plan.faults {
        if let Fault::Crash { node: n, at, .. } = fault {
            if *n == node {
                *at = to;
            }
        }
    }
    plan
}

// REQ: OA-NOD-017
#[test]
fn a_node_that_crashes_before_its_summary_is_on_disk_is_not_void_for_the_one_it_makes_after() {
    // Derivation: seed 21211889 without the faults that are not needed. Node 2 has a slow disk (654
    // ms a sync) and froze its summary of a window at 49.9 s; the ask of its tick at 49.950 s
    // carried that summary, and the crash at 50.123 s took it and the reports it listed from the
    // disk. The summary it froze after its restart was another one, and the others held two
    // signed by it: the honest node was void for the window at all the others for good, and not at
    // itself (checks (a) and (r)). The crash is moved over 1.6 s in steps of 100 ms, before, in and
    // after the sync, so the order does not depend on the one time of the seed.
    let plan = Plan::generate(21_211_889).without(&[1, 2, 5, 7, 8]);
    let mut times: Vec<u64> = (49_500..51_100).step_by(100).collect();
    times.push(50_123);
    for at in times {
        let outcome = run_plan(&crash_moved(&plan, 2, at), Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
    }
}

// REQ: OA-NOD-023, OA-NOD-032
#[test]
fn two_honest_nodes_whose_log_reads_fell_apart_read_together_the_next_time() {
    // Derivation: seed 21006502 without the faults that are not needed: node 0 floods, node 1's log
    // is damaged, nodes 2 and 3 are honest, and both crashed (74.0 s and 68.6 s) before a loss of
    // 407 of 1000 messages at node 3 from 81.2 s to 117.6 s. Node 2's read at 81.6 s brought nothing
    // for the loss, so it read again at 221.5 s, and node 3's reads at 75.4 s and 155.4 s found the
    // log of node 2 shut, so its next was at 295.4 s: each read while the other waited, the waits
    // doubled, and the records were apart in 38 windows at 500 s. Told of each other's waits the two
    // read together at 221.5 s. The crash of node 3 is moved over 20 s, which moves its reads
    // against those of node 2.
    let plan = Plan::generate(21_006_502).without(&[5, 6]);
    for at in (58_600..=78_600).step_by(2_500) {
        let outcome = run_plan(&crash_moved(&plan, 3, at), Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
    }
}

// REQ: OA-NOD-023
#[test]
fn the_first_read_that_brings_a_member_and_no_report_is_not_waited_out() {
    // Derivation: seed 22100482 without the faults that are not needed. Node 0 reads its log for
    // node 2 at 126 s and adopts an old window again with a member it lacked, whose reports it
    // held all of: nothing is replayed. That was counted as a read for nothing, and node 0 did not
    // read for node 2 until 266 s, 16 s after the end of the run, with the window apart. Now the
    // first such read of a member costs it no wait, and the read that brings the window is said to
    // have brought it: a `Gone` notice with a revision that replayed nothing.
    let plan = Plan::generate(22_100_482).without(&[0, 1, 2, 4, 5, 7]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let notices = &outcome.record.notices;
    let useful = notices.iter().any(|(t, n, notice)| {
        matches!(notice, Notice::Revised { replayed: 0, .. })
            && notices
                .iter()
                .any(|(at, m, gone)| at == t && m == n && matches!(gone, Notice::Gone { .. }))
    });
    assert!(useful, "no read brought a window without a replay");
}

// REQ: OA-NOD-032
#[test]
fn an_honest_peer_that_revised_is_not_blamed_for_its_claim_of_a_window_out_of_memory() {
    // Derivation: seed 24303065 without the fault that is not needed. Node 3 revised at 115.0 s and
    // claimed the 16th window with a record that lacked two proofs; node 0 took the proofs at 116.0 s,
    // when that window had left its memory, so its own claim of the window stayed as it was
    // before. The two old claims had the same members and other records. Node 3 took the proofs by
    // 123.0 s and answered from then on with node 0's record; node 0 asked three times, and said at
    // 126.0 s that the record of node 3 is not what its summaries make. The end of the loss on
    // all links (110,975 ms) is moved over 16 s, which moves the proofs and the revisions.
    let plan = Plan::generate(24_303_065).without(&[2]);
    for end in (104_975..=120_000).step_by(2_000) {
        let mut plan = plan.clone();
        for fault in &mut plan.faults {
            if let Fault::Loss {
                from: 75_169, to, ..
            } = fault
            {
                *to = end;
            }
        }
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "loss to {end} ms: {:?}",
            outcome.failures
        );
    }
}

// REQ: OA-NOD-020
#[test]
fn check_b_counts_the_claim_of_a_node_that_stops_just_after_it_names() {
    // Derivation: seed 23112566 without the faults that are not needed. Members 1 and 2 of five
    // compute wrong, and nodes 0, 3 and 4 hold the other claim, three of five. Node 0 names both
    // at 15,259 ms and stops for good at 15,260 ms, before the sync that lets its own claim be sent, so
    // the record holds that claim of two nodes only. The check counted the claim of a node
    // that crashed then and not of one that stopped for good; the node cannot know which it is.
    let plan = Plan::generate(23_112_566).without(&[0, 1, 2, 3, 4, 5, 6, 7]);
    let mut crashed = plan.clone();
    for fault in &mut crashed.faults {
        if let Fault::Dead { node, at } = *fault {
            *fault = crash(node, at, 5_000, 0, false);
        }
    }
    assert_ne!(plan.faults, crashed.faults);
    for plan in [plan, crashed] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(named_by(&outcome, 0), vec![1, 2]);
    }
}

// REQ: OA-NOD-020
#[test]
fn check_o_counts_a_summary_from_when_the_node_holds_it_and_not_from_when_it_was_refused() {
    // Derivation: seed 23109341 without the faults that are not needed. Node 1 is cut off to 75.2 s
    // while node 4 floods, and the summaries it then takes from its session empty the bucket of
    // node 4 at 79.0 s. The summary of node 4 for the 15th window comes at 79.0 s and again each
    // second, and is refused each time until the bucket has filled for it, at 89.0 s. So node 1
    // holds nothing of node 4 for nine seconds, and adopts the window at 90.0 s, `ABSENT_NS` after it
    // was ready, as it does without a replay. The check took the first arrival for the summary
    // being in. The summaries of a session have a bucket of their own now, so the run is one with the
    // planted bug that charges them to the same as before.
    let plan = Plan::generate(23_109_341).without(&[1, 2, 3]);
    let first = ToyScenario {
        seed: 23_109_341,
        crowd: 0,
    }
    .first_window();
    let outcome = run_plan(&plan, Bugs::none().with(Bug::OneSummaryBucket)).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let arrived = last_new_value(&outcome.record, 4, first + 14, &[1]);
    let kept = outcome.record.kept.get(&(1, 4, first + 14)).copied();
    assert!(arrived < 80_000, "{arrived}");
    assert!(kept.is_some_and(|t| t >= 89_000), "{kept:?}");
}

// REQ: OA-NOD-020
#[test]
fn check_f_counts_a_match_whose_checkpoint_was_never_sent() {
    // Derivation: seed 19806642 has node 0 trusted at 80.158 s, at its twelfth match, and crash
    // at 80.162 s, before the sync that lets the checkpoint of that twelfth window be sent. The check
    // read the checkpoints sent and counted eleven. The node held the twelfth when it said it was
    // trusted. In seed 23303639 node 3 has a slow disk (1,486 ms a sync): it matched its revised
    // checkpoint of the twelfth window at 97.07 s, adopted another window, and the twelfth had left
    // its memory when the sync was done at 98.42 s, so nobody was sent it. Seed 25108218 is the
    // first case again: node 4 is trusted at 80.186 s and crashes at 80.210 s. A node that is
    // trusted at its eleventh match is still found by the check in all three.
    let early = Bugs::none().with(Bug::TrustAfterEleven);
    for seed in [19_806_642, 23_303_639, 25_108_218] {
        assert_eq!(failed_checks(seed, Bugs::none()), Vec::<char>::new());
        assert!(failed_checks(seed, early).contains(&'f'), "seed {seed}");
    }
}

/// The toy run of `plan` and what check (m) says of it, with the summaries that every node refuses
/// (`Record::over_cap`) counted as values, as they were before: the windows of these runs are held to
/// the time of an older one only with their own bound counted from those, and no run is known that needs
/// it without (0 of 22,764 seeds). Gone on with as `run_scenario` does.
fn run_with_refused_values(plan: &Plan, bugs: Bugs) -> (Record, Vec<Failure>, Healing) {
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let run = |plan: &Plan| {
        let mut record = World::new(&scenario, plan, bugs).run().unwrap();
        record.over_cap.clear();
        record
    };
    let record = run(plan);
    let (mut failures, stats) = check(&scenario, plan, &record);
    let mut healing = stats.healing;
    if !stats.heal_later.is_empty() {
        let mut longer = plan.clone();
        longer.faults.push(Fault::Memory {
            keep: plan.keep_windows(scenario.keep_windows()),
            run_ms: SETTLE_END_MS,
        });
        let (late, more) = check_m_later(&scenario, &longer, &run(&longer), &stats.heal_later);
        failures.extend(late);
        healing = healing.plus(more);
    }
    (record, failures, healing)
}

// REQ: OA-NOD-020
#[test]
fn check_m_gives_a_window_the_time_of_an_older_one_that_a_disturbance_left_apart_and_no_more() {
    // Derivation: the checkpoint of a window covers every window before it. In seed 21900924 a
    // cut-off from 23.9 s to 53.3 s left the fourth window apart, an audit found it at 85 s and
    // it was settled at 96 s, inside the bound of check (n) after that cut-off (53.3 s and 60 s
    // and 6 s of replay: 119 s); the twelfth window, with no fault near it, was held to 93 s. In seed
    // 20802067 the seventh was found at 138 s and the replays it cost held back the search for the
    // windows the liar splits after it, all settled at 188 s (bound 120 s and 60 s and 13 s: 193 s).
    // Since a search is put off and a restart syncs before it sends, that run goes another way and
    // every window is settled inside its first bound.
    // Nodes that do not search for a difference older than memory are apart past the later time in
    // the second, and the check says so.
    let first = Plan::generate(21_900_924).without(&[0, 2, 4, 5]);
    let second = Plan::generate(20_802_067).without(&[0, 1, 2, 3, 4, 7, 9, 13]);
    for plan in [&first, &second] {
        let outcome = run_plan(plan, Bugs::none()).unwrap();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        let (_, failures, healing) = run_with_refused_values(plan, Bugs::none());
        assert!(failures.is_empty(), "{failures:?}");
        let asked = healing.asked;
        assert!(asked > 0 || plan.seed != first.seed, "seed {}", plan.seed);
    }
    let (_, failures, _) = run_with_refused_values(&second, Bugs::none().with(Bug::NoOldSearch));
    assert!(
        failures
            .iter()
            .any(|f| f.check == 'm' && f.text.contains("the bound of the disturbance")),
        "{failures:?}"
    );
}

/// The plan with a loss of nothing (0 of 1000 messages): the checks count it as a disturbance and
/// the run is the same.
fn with_idle_loss(plan: &Plan, from: u64, to: u64) -> Plan {
    let mut plan = plan.clone();
    plan.faults.push(Fault::Loss {
        scope: Scope::All,
        from,
        to,
        permille: 0,
        salt: 1,
    });
    plan
}

/// The failures of a check that say `text`.
fn failed_with<'a>(failures: &'a [Failure], check: char, text: &str) -> Vec<&'a str> {
    failures
        .iter()
        .filter(|f| f.check == check && f.text.contains(text))
        .map(|f| f.text.as_str())
        .collect()
}

// REQ: OA-NOD-020
#[test]
fn check_m_asks_at_the_later_time_for_the_checkpoint_too_and_not_only_for_what_the_logs_hold() {
    // Derivation: in seed 21900924 without the faults that are not needed one window is given until
    // 119 s, for an older one a cut-off left apart, and by then every healthy node has published the
    // same checkpoint of it. The record is then changed as a faulty node would have it: node 0
    // adopts the window and logs it as before, and (1) sent no checkpoint of it to anyone, or (2) sent
    // one with another state. What the logs hold is the same, so a check that reads only them at the
    // later time passes both. The window is the one whose missing checkpoint fails with the words
    // of the later time: exactly one, as `healing.asked` counts.
    let plan = Plan::generate(21_900_924).without(&[0, 2, 4, 5]);
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let (record, _, healing) = run_with_refused_values(&plan, Bugs::none());
    assert_eq!(healing.asked, 1);
    let of = "the bound of the disturbance";
    let mut found = (0, 0);
    let first = scenario.first_window();
    for window in first..first + REQUIRED_WINDOWS {
        let key = (0, LaneKind::Compare, window);
        let mut silent = record.clone();
        silent.published.remove(&key);
        let (failures, _) = check(&scenario, &plan, &silent);
        found.0 += failed_with(&failures, 'm', "n0 had published no checkpoint")
            .iter()
            .filter(|text| text.contains(of))
            .count();
        let mut other = record.clone();
        for published in other.published.get_mut(&key).unwrap() {
            published.body.state[0] ^= 1;
        }
        let (failures, _) = check(&scenario, &plan, &other);
        found.1 += failed_with(&failures, 'm', "had not published the same checkpoint")
            .iter()
            .filter(|text| text.contains(of))
            .count();
    }
    assert_eq!(found, (1, 1));
}

// REQ: OA-NOD-020
#[test]
fn check_m_asks_later_when_another_disturbance_falls_before_its_time_and_past_the_end_of_the_run() {
    // Derivation: a loss of nothing changes the plan the check reads and not the run. Seed 21900924
    // as above gives a window until 119 s. A loss from 110 s to 111 s moves that to 111 + 60 +
    // 12 = 183 s, inside the run; one from 110 s to 185 s to 185 + 60 + 19 = 264 s, past the end of the
    // run at 250 s, so the run is gone on with and the check asks there. In seed 20802067 one from
    // 190 s to 191 s moves 193 s to 191 + 60 + 20 = 271 s: nodes that do not search for a
    // difference older than memory are apart then still, and are found in the run gone on with.
    // Before, nothing was asked of any of them.
    let first = Plan::generate(21_900_924).without(&[0, 2, 4, 5]);
    for (to, counts) in [(111_000, (0, 1, 0)), (185_000, (0, 0, 1))] {
        let plan = with_idle_loss(&first, 110_000, to);
        let (_, failures, healing) = run_with_refused_values(&plan, Bugs::none());
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            (healing.asked, healing.moved, healing.later),
            counts,
            "{healing:?}"
        );
        assert_eq!(healing.past_end + healing.released, 0, "{healing:?}");
    }
    let second = Plan::generate(20_802_067).without(&[0, 1, 2, 3, 4, 7, 9, 13]);
    let later = with_idle_loss(&second, 190_000, 191_000);
    let (_, failures, _) = run_with_refused_values(&later, Bugs::none().with(Bug::NoOldSearch));
    assert!(
        !failed_with(&failures, 'm', "by 271000 ms, the bound").is_empty(),
        "{failures:?}"
    );
}

// REQ: OA-NOD-020
#[test]
fn check_i_gives_the_nodes_the_time_of_a_value_of_an_old_window_a_liar_gave_near_the_end() {
    // Derivation: in seed 24110362 without the faults that are not needed node 4 gives two summaries of
    // each window for the whole run. Of the 15th and 16th window all the healthy nodes hold one of
    // the two from 134 s on, and the same record. At 220.02 s node 4 answers node 1 with the
    // other, and in 40 ms all hold the proof. The windows are in the log only: nodes 0, 1 and 2 have
    // theirs open and go back at 240 s to 242 s, and node 3 has just closed a session, so it reads
    // at 233 s, replays 43 windows at 2 a tick and is done at 257 s, 7 s after the end of the run. No
    // node could have been told by then. The check asks after the bound of the value (220 s and
    // 80 + 46 + 3 ticks, 10 s and 1 s: 360 s) in the run gone on with. A node that never
    // revises is apart then still, and is found.
    let plan = Plan::generate(24_110_362).without(&[0, 2, 3, 5, 6, 7]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let stats = &outcome.stats;
    assert_eq!(stats.settled_later, (1, 0));
    assert!(
        (250_000..stats.settle_later).contains(&stats.healed_ms) && stats.settle_later < 365_000,
        "healed at {} ms, asked at {} ms",
        stats.healed_ms,
        stats.settle_later
    );
    assert_eq!(late_value_ms(220_000, 2), 80_000 + 46_000 + 3_000 + 11_000);
    assert!(220_000 + late_value_ms(220_000, 2) < SETTLE_END_MS);
    // The same run gone on with: its record passes, and a record in which node 3 never took the value
    // in, so that it is apart from the others at the bound, does not.
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let mut longer = plan.clone();
    longer.faults.push(Fault::Memory {
        keep: plan.keep_windows(scenario.keep_windows()),
        run_ms: SETTLE_END_MS,
    });
    let mut record = run_plan(&longer, Bugs::none()).unwrap().record;
    let asked = |record: &Record| check_i_later(&scenario, &longer, record, stats.settle_later);
    assert_eq!(asked(&record), (true, None));
    let window = scenario.first_window() + 14;
    record.held_sets.get_mut(&(3, window)).unwrap().pop();
    let (_, failure) = asked(&record);
    assert_eq!(failure.map(|f| f.check), Some('i'));
    // Nor does one whose sets are the same and whose record is not, from the window on.
    let mut record = run_plan(&longer, Bugs::none()).unwrap().record;
    for ((node, _, w), published) in &mut record.published {
        if *node == 3 && *w > window {
            published.iter_mut().for_each(|p| p.body.root[0] ^= 1);
        }
    }
    let (_, failure) = asked(&record);
    assert!(failure.is_some_and(|f| f.text.contains("published no checkpoint that is the same")));
    // A claim of the same inputs with another state is no window on its way: it fails at once.
    let mut computed = outcome.record.clone();
    let key = (1, LaneKind::Compare, scenario.first_window() + 37);
    let last = computed
        .published
        .get_mut(&key)
        .unwrap()
        .last_mut()
        .unwrap();
    last.body.state[0] ^= 1;
    let (failures, _) = check(&scenario, &plan, &computed);
    assert!(!failed_with(&failures, 'i', "n0 and n1 hold different comparison").is_empty());
    // Node 3 cut off from 219 s to 490 s never gets the value, and the run fails for it.
    let mut cut = plan.clone();
    cut.faults.push(Fault::Partition {
        side: 0b01000,
        from: 219_000,
        to: 490_000,
    });
    let outcome = run_plan(&cut, Bugs::none()).unwrap();
    assert!(
        !failed_with(&outcome.failures, 'i', "the bound of a value").is_empty(),
        "{:?}",
        outcome.failures
    );
    // A difference with no such value is asked at the end of the run, as it was.
    let broken = run_plan(&dead_plan_healed(), Bugs::none().with(Bug::NeverRevise)).unwrap();
    assert!(!failed_with(&broken.failures, 'i', "hold different member sets").is_empty());
    assert_eq!(broken.stats.settle_later, 0);
}

// REQ: OA-NOD-020
#[test]
fn check_i_counts_a_value_of_an_old_window_from_when_a_node_may_take_it() {
    // Derivation: in seed 21903495 without the faults that are not needed node 1 floods. Of the third
    // window the healthy nodes 2 and 3 take one summary of it at 12 s, and four more of 5,000 reports
    // come from 11 s to 15 s, where a window of the toy holds 64: every node refuses them. The header of
    // one of these, in the answer to an audit, is the first thing of a second value a node may take: node 3
    // is handed it at 223.03 s and node 2 the proof 60 ms after, 200 s after the window left their
    // memory. Both have a session of the log open or read, and replay 43 windows at 2 a tick, node 2
    // from 223 s to 243 s and node 3 from 232 s, past the end of the run at 250 s. The check asks after
    // the bound of the value (223 s and 80 + 46 + 3 ticks, 10 s and 1 s: 363 s) in the run gone on
    // with, where they hold one record. Counted from the refused summaries no value came late, and
    // the run failed at its end.
    let plan = Plan::generate(21_903_495).without(&[0, 2, 3, 6, 7, 9, 10]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let stats = &outcome.stats;
    assert_eq!(stats.settled_later, (1, 0));
    assert!(
        (363_000..364_000).contains(&stats.settle_later),
        "{} ms",
        stats.settle_later
    );
    assert!(
        (250_000..260_000).contains(&stats.healed_ms),
        "{} ms",
        stats.healed_ms
    );
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let window = scenario.first_window() + 2;
    // A record in which no node was ever handed the value in such a form has no value on its way: the
    // sets are asked for at the end of the run.
    let mut never = outcome.record.clone();
    let mut refused = 0;
    for ((_, w, _, _, _), taken) in &mut never.over_cap {
        if *w == window {
            *taken = None;
            refused += 1;
        }
    }
    assert!(refused >= 8, "{refused} refused");
    let (failures, stats) = check(&scenario, &plan, &never);
    assert!(!failed_with(&failures, 'i', "hold different member sets").is_empty());
    assert_eq!(stats.settle_later, 0);
    // A node that never takes the value in is apart at the bound, and is found.
    let mut longer = plan.clone();
    longer.faults.push(Fault::Memory {
        keep: plan.keep_windows(scenario.keep_windows()),
        run_ms: SETTLE_END_MS,
    });
    let mut record = run_plan(&longer, Bugs::none()).unwrap().record;
    let until = outcome.stats.settle_later;
    assert_eq!(
        check_i_later(&scenario, &longer, &record, until),
        (true, None)
    );
    record.held_sets.get_mut(&(3, window)).unwrap().pop();
    let (_, failure) = check_i_later(&scenario, &longer, &record, until);
    assert_eq!(failure.map(|f| f.check), Some('i'));
}

/// A cut-off longer than the memory with no liar, healed well before the end of the run.
fn dead_plan_healed() -> Plan {
    written(
        7,
        4,
        vec![Fault::Partition {
            side: 0b0011,
            from: 30_000,
            to: 90_000,
        }],
    )
}

// REQ: OA-NOD-020
#[test]
fn a_run_that_ends_with_nodes_apart_and_heals_when_gone_on_with_says_when() {
    // Derivation: a cut-off of two nodes from the other two that ends 2 s before the end of the run at
    // 250 s. The windows of the cut-off are apart at the end, the two sides exchange what they lack
    // after it, from their logs, and hold one record well before 500 s: check (r) fails nothing,
    // and the time is said. In a run with no fault nothing is said.
    let plan = written(
        7,
        4,
        vec![Fault::Partition {
            side: 0b0011,
            from: 190_000,
            to: 248_000,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(failed_with(&outcome.failures, 'r', "").is_empty());
    let healed = outcome.stats.healed_ms;
    assert!((250_001..400_000).contains(&healed), "{healed}");
    let quiet = run_plan(&written(7, 4, Vec::new()), Bugs::none()).unwrap();
    assert_eq!(quiet.stats.healed_ms, 0);
}

// REQ: OA-NOD-020
#[test]
fn check_b_still_fails_a_naming_without_a_majority_by_a_node_that_stops_later_or_just_after() {
    // Derivation: seed 23112566 as above: node 0 names members 1 and 2 with its own claim and those of
    // nodes 3 and 4 behind it, three of five, and stops 1 ms later. (1) With the claims of node 3
    // taken from the record two are left and the naming is wrong, stop or no stop. (2) With the stop
    // of node 0 in the plan the check reads moved 20 s on, a claim of node 0 that was never sent
    // is not explained by it, and the naming fails too.
    let plan = Plan::generate(23_112_566).without(&[0, 1, 2, 3, 4, 5, 6, 7]);
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    // The naming at 15.259 s, of the second window; those of the first were at 10.2 s.
    let wrong = format!(
        "in comparison window {} at 15259 ms, where no claim",
        scenario.first_window() + 1
    );
    let wrong = wrong.as_str();
    let (failures, _) = check(&scenario, &plan, &outcome.record);
    assert!(failed_with(&failures, 'b', wrong).is_empty());
    let mut alone = outcome.record.clone();
    alone.published.retain(|(node, _, _), _| *node != 3);
    let (failures, _) = check(&scenario, &plan, &alone);
    assert!(!failed_with(&failures, 'b', wrong).is_empty());
    let mut later = plan.clone();
    for fault in &mut later.faults {
        if let Fault::Dead { at, .. } = fault {
            *at += 20_000;
        }
    }
    let (failures, _) = check(&scenario, &later, &outcome.record);
    assert!(!failed_with(&failures, 'b', wrong).is_empty());
}

// REQ: OA-NOD-020
#[test]
fn check_o_still_fails_a_late_adoption_and_takes_a_refusal_only_from_a_budget_notice_near_it() {
    // Derivation: seed 23109341 as above, with one bucket: node 1 is said to have run out of budget for node 4, refuses
    // its summary of the 15th window and adopts the window 1 s after it holds it, in a replay. (1) An
    // adoption more than `PROMPT_MS` later is one the replay held up, and fails. (2) Without the
    // notice, or (3) with it 200 s before, when a bucket fills in 55 s and nothing was refused
    // between, nothing explains why the summary that came at 79 s was not held, and the adoption at
    // 90 s fails.
    let plan = Plan::generate(23_109_341).without(&[1, 2, 3]);
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let window = scenario.first_window() + 14;
    let outcome = run_plan(&plan, Bugs::none().with(Bug::OneSummaryBucket)).unwrap();
    let of = format!("n1 adopted window {window} ");
    let fails = |record: &Record| {
        let (failures, _) = check(&scenario, &plan, record);
        !failed_with(&failures, 'o', &of).is_empty()
    };
    assert!(!fails(&outcome.record));
    let mut late = outcome.record.clone();
    *late.adopts.get_mut(&(1, window)).unwrap() += PROMPT_MS + 5_000;
    assert!(fails(&late));
    let budget = |notice: &Notice| *notice == Notice::Budget { member: 4 };
    let mut unsaid = outcome.record.clone();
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
fn check_b_asks_for_a_split_of_each_healthy_node_that_held_one_and_of_no_other() {
    // Derivation: nodes 0 and 1 of four compute wrong the same way from the start, so every window is
    // two claims with two nodes each, and nodes 2 and 3 hold all four claims of it: each says a split
    // of each window. With what node 2 said of one window taken out of the record, (b) fails and
    // names the node and the window, though node 3 said it of that window and node 2 of the others.
    let compute = |node| Fault::Compute { node, from: 0 };
    let plan = Plan {
        seed: 1,
        members: 4,
        faults: vec![compute(0), compute(1)],
    };
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let window = scenario.first_window() + 5;
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.stats.splits, 1);
    let split = Notice::Split {
        lane: LaneKind::Compare,
        window,
    };
    let mut quiet = outcome.record.clone();
    quiet
        .notices
        .retain(|(_, node, notice)| *node != 2 || *notice != split);
    assert_eq!(quiet.notices.len() + 1, outcome.record.notices.len());
    let asked = |record: &Record| {
        let (failures, stats) = check(&scenario, &plan, record);
        assert_eq!(stats.splits, 1);
        let about = failures.iter().filter(|f| f.text.contains("even split"));
        about.map(|f| (f.check, f.text.clone())).collect::<Vec<_>>()
    };
    let failures = asked(&quiet);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].0, 'b');
    assert!(failures[0].1.contains(&format!(
        "n2 held an even split of comparison window {window}"
    )));
    // Node 3's claim of the window came to node 2 after it had left memory: node 2 held one
    // against two, which is no split, and only node 3 is asked for one.
    for (to, _, _, at) in quiet
        .received
        .get_mut(&(3, LaneKind::Compare, window))
        .unwrap()
    {
        if *to == 2 {
            *at = 200_000;
        }
    }
    assert_eq!(asked(&quiet), vec![]);
}

// REQ: OA-NOD-020
#[test]
fn two_wrong_claims_against_two_right_ones_are_no_split_when_no_healthy_node_heard_both_right_ones()
{
    // Derivation: the plan of seed 27400564 less the faults it does not need. Nodes 1 and 2 compute
    // window 358938003 wrong in the same way, and node 0 is cut off from all from 21.4 s to 79.3 s:
    // its right claim comes to node 1 at 80.0 s, when the window has left memory, and never to node
    // 3, which held one right claim against two wrong ones and says that they disagree.
    let plan = Plan::generate(27_400_564).without(&[2, 4, 5, 6]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let (lane, window) = (LaneKind::Compare, 358_938_003);
    let state = |node: usize| {
        outcome.record.published[&(node, lane, window)][0]
            .body
            .state
    };
    assert_eq!((state(0), state(1)), (state(3), state(2)));
    assert_ne!(state(0), state(1));
    let said = |notice: Notice| {
        let all = outcome.record.notices.iter();
        all.filter(|(_, node, n)| *node == 3 && *n == notice)
            .count()
    };
    assert_eq!(said(Notice::Disagree { lane, window }), 1);
    assert_eq!(said(Notice::Split { lane, window }), 0);
}

// REQ: OA-NOD-020
#[test]
fn a_node_that_decided_a_window_by_a_claim_passed_on_has_no_split_of_it_to_say() {
    // Derivation: the plan of seed 30000992. Nodes 1 and 3 of five compute wrong; node 4 is down from
    // 35.1 s to 54.1 s and its link with node 2 lost from 37.9 s, so what reached it itself of window
    // 358938005 is its own claim and node 0's against two. Node 2's claim was passed on to it by
    // another: three of five, and it names nodes 1 and 3.
    let outcome = run_seed(30_000_992, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let (lane, window) = (LaneKind::Compare, 358_938_005);
    let direct = &outcome.record.received[&(2, lane, window)];
    assert!(!direct.iter().any(|(to, ..)| *to == 4));
    let named: Vec<usize> = outcome
        .record
        .notices
        .iter()
        .filter_map(|(_, node, notice)| match notice {
            Notice::Compute {
                member, window: w, ..
            } if *node == 4 && *w == window => Some(*member),
            _ => None,
        })
        .collect();
    assert_eq!(named, vec![1, 3]);
}

// REQ: OA-NOD-029
#[test]
fn a_replay_that_reaches_a_report_a_flipped_bit_spoiled_reads_it_from_the_log_and_ends() {
    // Derivation: seed 29307895 less the faults it does not need. Node 0's disk is damaged at 54 s. Node 1
    // adopted window 9 without node 2, which was down, and has a replay from it when a bit flips in its
    // own reports of window 12 at 75.5 s, before node 2 took them in: nobody else has them. The
    // replay stood at that window to the end, no other revision went ahead, and the two healthy nodes
    // held different members of window 9 for good (checks (i) and (r)). Now both hold members 1 and 2
    // in it within 5 s of the flip.
    let plan = Plan::generate(29_307_895).without(&[0, 5, 6, 7, 8]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in [1, 2] {
        let held = &outcome.record.held_sets[&(node, 358_938_009)];
        let (at, last) = held.last().unwrap();
        assert_eq!(last.unwrap().0.present, 0b110, "n{node}");
        assert!(*at <= 80_469, "n{node} at {at} ms");
    }
}

// REQ: OA-NOD-020
#[test]
fn check_l_counts_what_the_first_blocks_of_a_read_brought_and_nothing_from_before_the_read() {
    // Derivation: in seed 31306605 node 3 asks for the blocks of its log at 140.0 s, goes back to a
    // window older than its memory as one of them comes, and says `Deep` 1 ms later, with the last.
    // The read brought something, so the next, 80 s later, is no second one for nothing. With the
    // same return a millisecond before the read was asked for, the read brought nothing, and the
    // check fails. (Seed 30501884 did the same before a replay waited ten ticks at most for an audit.)
    let (node, read) = (3, 140_040);
    let plan = Plan::generate(31_306_605).without(&[4, 5, 7]);
    let mut outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let record = &mut outcome.record;
    let (asked, _) = *record
        .reads_asked
        .iter()
        .rfind(|(at, n)| *n == node && *at <= read)
        .unwrap();
    let gone = record
        .notices
        .iter_mut()
        .find(|(at, n, notice)| *n == node && *at >= asked && matches!(notice, Notice::Gone { .. }))
        .unwrap();
    assert!(gone.0 < read, "gone back at {} ms", gone.0);
    gone.0 = asked - 1;
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let (failures, _) = check(&scenario, &plan, record);
    assert!(
        failures
            .iter()
            .any(|f| f.check == 'l' && f.text.starts_with("n3 ")),
        "{failures:?}"
    );
}

// REQ: OA-NOD-028
#[test]
fn a_node_back_from_a_cut_off_keeps_the_summaries_in_its_memory_of_a_member_that_floods() {
    // Derivation: seed 28611365 less the faults it does not need. Node 1 is cut off from 22.8 s to
    // 97.5 s and node 3 floods. Back, node 1 takes 11 windows of its memory and 7 of its log from node 3.
    // Charged to one bucket these emptied it, and each refill, one window a period, went to one of the
    // windows node 3 signed since: node 1 refused the summary of window 27, which its peers handed it
    // every second, from 145 s to 181 s, and held another set than they did (check (m)).
    let plan = Plan::generate(28_611_365).without(&[0, 1, 2, 3, 4, 5, 6, 7]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let kept = outcome.record.kept[&(1, 3, 358_938_027)];
    let adopted = outcome.record.adopts[&(1, 358_938_027)];
    assert!(
        kept <= adopted,
        "kept at {kept} ms, adopted at {adopted} ms"
    );
}

// REQ: OA-NOD-020
#[test]
fn check_r_asks_for_the_same_record_and_not_only_for_the_same_sets() {
    // Derivation: the run of the test of check (i) above, gone on with to 500 s: its nodes held different
    // reports at the end and hold the same now, so (r) passes. The same run fails it when node 3 never
    // took the last value of the 15th window in, and when the sets of its log are the same and its
    // checkpoints of every window after that are of another record, as in seed 26207371.
    let plan = Plan::generate(24_110_362).without(&[0, 2, 3, 5, 6, 7]);
    let scenario = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    };
    let first = scenario.first_window();
    let mut longer = plan.clone();
    longer.faults.push(Fault::Memory {
        keep: plan.keep_windows(scenario.keep_windows()),
        run_ms: SETTLE_END_MS,
    });
    let record = run_plan(&longer, Bugs::none()).unwrap().record;
    assert_eq!(check_r_later(first, &longer, &record), None);
    let mut other = record.clone();
    for ((node, _, w), published) in &mut other.published {
        if *node == 3 && *w > first + 14 {
            published.iter_mut().for_each(|p| p.body.root[0] ^= 1);
        }
    }
    let failure = check_r_later(first, &longer, &other).unwrap();
    assert_eq!(failure.check, 'r');
    assert!(failure
        .text
        .contains("published no checkpoint that is the same"));
    let mut apart = record;
    let (log, _) = &mut apart.disks[3];
    let (all, _, _) = frames(log);
    let kept: Vec<u8> = all
        .iter()
        .filter(|p| p.first() != Some(&TAG_REVISE))
        .flat_map(|p| frame(p))
        .collect();
    *log = kept;
    let failure = check_r_later(first, &longer, &apart).unwrap();
    assert!(failure.text.contains("hold different members or reports"));
}

// REQ: OA-NOD-023
#[test]
fn a_set_written_while_the_block_of_its_window_is_read_is_the_one_the_node_goes_on_from() {
    // Derivation: seeds 26207371 and 26304473 without the faults that are not needed. In both node 3
    // is cut off from the others, reads its log when it is back, and a revision of it writes a
    // newer set of a window that has left its memory while the block of the window is on its way
    // from the log (in the first window 6, 14 reports for 13). A proof against the liar then takes
    // the added report out again. A node that kept the set from before the revision sees no change to
    // its record, replays nothing, and holds another record than the others in every window after
    // it, with the same sets in its log: check (i) fails at the end of the run, or two honest
    // nodes say of each other that the record is false (check (a)).
    for (seed, not_needed) in [
        (26_207_371, &[2, 4, 5, 9][..]),
        (26_304_473, &[0, 1, 2, 3, 5, 6][..]),
    ] {
        let plan = Plan::generate(seed).without(not_needed);
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "seed {seed}: {:?}",
            outcome.failures
        );
    }
}

// REQ: OA-NOD-018
#[test]
fn half_of_the_seeds_finish_the_reads_of_a_log_in_another_order_than_they_were_asked_for() {
    // Derivation: `Action::ReadLog` promises no order. A seed whose disks keep it has no read that was
    // done after one asked for later; of the others, those that read a block of more ranges than one
    // have some. The same seed gives the same count again.
    let overtaken = |seed: u64| {
        let outcome = run_seed(seed, Bugs::none()).unwrap();
        outcome.record.reads_overtaken
    };
    let counts: Vec<u64> = (0..40).map(overtaken).collect();
    let some = counts.iter().filter(|n| **n > 0).count();
    assert!((4..=36).contains(&some), "{counts:?}");
    let at = counts.iter().position(|n| *n > 0).unwrap();
    assert_eq!(overtaken(at as u64), counts[at]);
}

// REQ: OA-NOD-017
#[test]
fn a_node_that_restarts_is_not_void_for_a_summary_its_crash_took_whatever_else_the_plan_has() {
    // Derivation: seed 25604658 without the faults that are not needed: node 3 has a late feed and
    // stops at 85.050 s; its tick had given its summary of the 16th window before the sync, and nodes 1
    // and 2 said at 104.02 s that it signed two. The crash is moved over 1.6 s, as in the
    // test of seed 21211889.
    let plan = Plan::generate(25_604_658).without(&[1, 4, 5, 6, 7]);
    let mut times: Vec<u64> = (84_300..85_900).step_by(100).collect();
    times.push(85_050);
    for at in times {
        let outcome = run_plan(&crash_moved(&plan, 3, at), Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
    }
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
    // member is not heard: three of the list of five is more than half, so each honest node names
    // node 3 as soon as the three claims are in, with no wait for node 4 (which counts in the list
    // all the same). The bound is a few ticks past the first wrong checkpoint, and no
    // disagreement is said first.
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
    assert!(
        outcome.stats.named_after_ms.iter().all(|t| *t <= 20_000),
        "{:?}",
        outcome.stats.named_after_ms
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
    let (burst, refill) = summary_budget(<ToyEngine as Engine>::MAX_ITEMS, 6);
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
    // checkpoint within `flood_lag_ms` (17 s at the toy's memory of 6 windows) of the later of its
    // being ready and the last value of member 4 for it or any window before to reach them, and
    // name member 0.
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

// REQ: OA-NOD-020
#[test]
fn a_summary_released_70_seconds_after_its_window_is_ready_passes_check_m_counted_from_the_release()
{
    // Derivation: member 1 of four floods from 24.3 s to the end and, from 2.7 s to 101.3 s,
    // keeps back a second summary of each window and then releases them one a second, the
    // oldest first. The windows ready from 29.3 s (5 s after the flood began) have a summary
    // that reaches the healthy nodes after 101.3 s: a window ready at 30 s is held to one member
    // set 72 s or more after it was ready, though the bound for a memory of 40 windows, which a
    // plan that drips summaries has, is 34 s (`flood_lag_ms`: the 10 s wait, 20 s of replay at 2
    // windows a tick, three ticks and 1 s). The bound counts from the last value of the liar
    // for the window or any before it to first reach a healthy node, so the check passes, and
    // the longest time from that is 8 s; counted from the window being ready the run takes 82 s,
    // which is what makes it fail.
    let plan = Plan {
        seed: 3542,
        members: 4,
        faults: vec![
            Fault::Flood {
                node: 1,
                from: 24_297,
                to: WHOLE_RUN,
            },
            Fault::DripSummaries {
                node: 1,
                from: 2_681,
                to: 101_281,
            },
        ],
    };
    assert_eq!(flood_lag_ms(6, 2), 17_000);
    assert_eq!(flood_lag_ms(40, 2), 34_000);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(
        outcome.stats.flood_since_ready_ms >= 70_000,
        "{} ms from the window being ready",
        outcome.stats.flood_since_ready_ms
    );
    assert!(
        outcome.stats.flood_lag_ms <= flood_lag_ms(40, 2),
        "{} ms from the last new value",
        outcome.stats.flood_lag_ms
    );
}

// REQ: OA-NOD-020
#[test]
fn a_value_that_came_as_a_summary_no_node_takes_counts_from_its_header() {
    // Derivation: in seed 31358051 the second value of node 0 for the fourth window comes to the
    // healthy nodes at 16.0 s as a summary of 5,000 reports, where a window of the toy holds 64, and they
    // refuse it. The header in the answer to an audit, at 191.3 s, is the first of it a node can
    // take, and check (m) counts from it. A value that came whole counts from when it came.
    let plan = Plan::generate(31_358_051).without(&[1, 3, 4, 7, 11]);
    let first = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    }
    .first_window();
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let healthy = [1, 3, 4];
    let w = first + 3;
    let low = (0, w, [0u8; 32], 0u32, 0usize);
    let high = (0, w, [0xffu8; 32], u32::MAX, usize::MAX);
    let big = outcome.record.arrivals.range(low..=high);
    let refused = big
        .filter(|((_, _, _, count, to), _)| *count > 64 && healthy.contains(to))
        .map(|(_, at)| *at)
        .min();
    assert!(refused.is_some_and(|t| t < 17_000), "{refused:?}");
    let counted = last_new_value(&outcome.record, 0, w, &healthy);
    assert!((191_000..192_000).contains(&counted), "{counted}");
}

// REQ: OA-NOD-020
#[test]
fn only_the_first_arrival_of_a_value_moves_the_start_of_the_bound_of_check_m() {
    // Derivation: summary A of a window reaches healthy node 1 at 10 s and node 2 at 12 s, and a
    // second summary B of it (the two values of a liar that gives one to some peers and one to
    // others) reaches node 2 at 20 s and node 1 at 25 s: the first of each is 10 s and 20 s,
    // and the later of those, 20 s, is the start. A value only the liar itself was handed, at
    // 99 s, is not the healthy nodes'. A value that reaches a healthy node for the first time at
    // 40 s moves the start to 40 s.
    use oa_node_check::sim::world::Record;
    let mut record = Record::default();
    let (a, b, c, d) = ([1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32]);
    for (value, receiver, time) in [
        (a, 1, 10_000),
        (a, 2, 12_000),
        (b, 2, 20_000),
        (b, 1, 25_000),
        (c, 3, 99_000),
    ] {
        record.arrivals.insert((3, 7, value, 55, receiver), time);
    }
    assert_eq!(last_new_value(&record, 3, 7, &[0, 1, 2]), 20_000);
    assert_eq!(last_new_value(&record, 3, 8, &[0, 1, 2]), 0);
    record.arrivals.insert((3, 7, d, 56, 1), 40_000);
    assert_eq!(last_new_value(&record, 3, 7, &[0, 1, 2]), 40_000);
    // A summary of more reports than a window holds, which every node refuses, moves nothing at 50 s;
    // its header, handed to node 2 at 60 s, does.
    let big = |receiver| (3, 7, [5u8; 32], 5_000, receiver);
    for receiver in [1, 2] {
        record.arrivals.insert(big(receiver), 50_000);
        record.over_cap.insert(big(receiver), None);
    }
    assert_eq!(last_new_value(&record, 3, 7, &[0, 1, 2]), 40_000);
    record.over_cap.insert(big(2), Some(60_000));
    assert_eq!(last_new_value(&record, 3, 7, &[0, 1, 2]), 60_000);
    // In a run: member 4 floods the windows ahead from 5 s, some windows every period over and
    // over, so its summary of the tenth window (ready at 65 s) first reaches the healthy nodes
    // when the window comes inside the bounds, a few seconds before it is ready, and is handed
    // over again every few seconds after. Only the first counts: the start is before the window
    // is ready, not at the last copy.
    let plan = lying_plan(
        5,
        vec![Fault::Flood {
            node: 4,
            from: 5_000,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    let first = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    }
    .first_window();
    let w = first + 10;
    let ready = nominal_ready_ms(first, w);
    let last = last_new_value(&outcome.record, 4, w, &[0, 1, 2, 3]);
    assert!(
        last > 0 && last < ready,
        "the last new value came at {last} ms, ready at {ready}"
    );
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
    // 230 windows replayed in 20 s at each healthy node; the toy replays 2 windows a tick, in a
    // second lane for a revision of more than that, and no tick has more (check (k)); the peers
    // that replay at the budget end with the same sets (checks (g) to (i)). With the planted bug
    // that has a replay adopt all its windows in one tick, check (k) fails.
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
    let rate = <ToyEngine as Engine>::REPLAY_WINDOWS_PER_TICK;
    assert_eq!(outcome.stats.replayed, rate, "most windows in one tick");
    let broken = run_plan(&plan, Bugs::none().with(Bug::NoReplayBudget)).unwrap();
    assert!(
        broken.failures.iter().any(|f| f.check == 'k'),
        "{:?}",
        broken.failures
    );
    assert!(broken.stats.replayed > rate);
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
    assert_eq!(named_by(&outcome, 1), vec![2]);
    assert_eq!(named_by(&outcome, 3), vec![2]);
}

// REQ: OA-NOD-030
#[test]
fn a_node_is_not_named_on_part_of_a_group_while_the_members_are_revising() {
    // Derivation: of five members, 0 and 1 compute wrong the same way, 2 and 4 are right, and
    // member 3 is right too but drips summaries, so the others learn that it is void for one
    // window after another and revise, each at its own time. For a window it is not void for
    // the list is five, and 2, 3 and 4 hold the claim: three of five is more than half, and
    // every node names 0 and 1. For a window it is void for the list is four and the claim has
    // two holders, which is half: nobody is named there, so no honest node is, at any time of
    // any revision. (A rule that decided on half, or one that took a node not heard for gone,
    // would name 2 or 4 for those windows.)
    // (The plan is written out: the generator has changed since.)
    let plan = Plan {
        seed: 929,
        members: 5,
        faults: vec![
            Fault::Clock {
                node: 4,
                skew_ms: 322,
                drift_ppm: 292,
            },
            Fault::Compute { node: 1, from: 0 },
            Fault::Compute { node: 0, from: 0 },
            Fault::DripSummaries {
                node: 3,
                from: 978,
                to: 112_881,
            },
        ],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..5 {
        assert_eq!(named_by(&outcome, node), vec![0, 1], "n{node}");
    }
}

// REQ: OA-NOD-020
#[test]
fn a_naming_that_was_right_when_made_is_not_failed_by_a_split_that_came_after() {
    // Derivation: of five members, 0 computes wrong from 25.4 s, and 3 from 47.1 s; member 2
    // drips summaries, so the others learn that it is void for window 358938003 late and revise
    // it. At 56 s nodes 0, 1, 3 and 4 named member 0 with three claims (1, 3, 4) against one,
    // which is right. Node 3 then replayed the window with its faulty engine and published the
    // same wrong state as member 0, so in what was finally published the window is two claims
    // with two nodes each. Check (b) judges a naming by the claims published up to the time of
    // it (three of five held the claim), not by the final state, and every node ends having
    // named 0 and 3 and nobody else.
    // (The plan of the seed is written out: the generator has changed since.)
    let plan = Plan {
        seed: 5482,
        members: 5,
        faults: vec![
            Fault::Compute {
                node: 0,
                from: 25_444,
            },
            Fault::Compute {
                node: 3,
                from: 47_070,
            },
            Fault::DripSummaries {
                node: 2,
                from: 10_614,
                to: 112_589,
            },
        ],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..5 {
        assert_eq!(named_by(&outcome, node), vec![0, 3], "n{node}");
    }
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

/// A plan of four members of which member 3 gives no summary for 345 s (69 windows of 5 s, of
/// which the nodes keep 64) and then gives them, and member 0 computes wrong from 360 s.
fn hoard_plan(two: bool, split_ms: u64) -> Plan {
    // Five members: node 3 lies, node 0 computes wrong, and nodes 1, 2 and 4 are the three of five
    // that make a naming (with four, one wrong and one unheard are half of the list: nobody is named).
    Plan {
        seed: 9,
        members: 5,
        faults: vec![
            Fault::Hoard {
                node: 3,
                from: 0,
                to: 345_000,
                two,
                split_ms,
            },
            Fault::Compute {
                node: 0,
                from: 360_000,
            },
        ],
    }
}

/// The windows the member sets of the three healthy nodes differ in at a time, by the latest
/// checkpoint each had published of the newest window it had: its cover has a cell for every
/// window before.
fn windows_apart(outcome: &oa_node_check::sim::run::Outcome, t: u64) -> usize {
    windows_apart_of(outcome, t, 70)
}

/// The same for the first `count` windows.
fn windows_apart_of(outcome: &oa_node_check::sim::run::Outcome, t: u64, count: u64) -> usize {
    let views: Vec<_> = (0..3)
        .map(|n| {
            outcome
                .record
                .published
                .range((n, LaneKind::Compare, 0)..=(n, LaneKind::Compare, u64::MAX))
                .flat_map(|((_, _, w), v)| {
                    v.iter()
                        .filter(|p| p.time <= t)
                        .map(move |p| (*w, p.time, p.cover.clone()))
                })
                .max_by_key(|(w, time, _)| (*w, *time))
                .map(|(_, _, cover)| cover)
                .unwrap()
        })
        .collect();
    (0..count)
        .filter(|i| {
            let cells: Vec<_> = views.iter().map(|c| c.get(*i)).collect();
            cells.iter().any(|c| *c != cells[0])
        })
        .count()
}

/// How long after `from` the member sets of the three healthy nodes are the same for good, by
/// the second, up to 100 s after.
fn settled_after(outcome: &oa_node_check::sim::run::Outcome, from: u64) -> u64 {
    settled_after_of(outcome, from, 70)
}

/// The same for the first `count` windows.
fn settled_after_of(outcome: &oa_node_check::sim::run::Outcome, from: u64, count: u64) -> u64 {
    let times: Vec<u64> = (from..=from + 100_000).step_by(1_000).collect();
    let apart = times
        .iter()
        .rposition(|t| windows_apart_of(outcome, *t, count) != 0);
    apart.map_or(0, |i| times[i] + 1_000 - from)
}

/// Whether any node said a member ran out of budget in the run.
fn said_budget(outcome: &oa_node_check::sim::run::Outcome) -> bool {
    outcome
        .record
        .notices
        .iter()
        .any(|(_, _, notice)| matches!(notice, Notice::Budget { .. }))
}

/// The windows of the first 70 that the latest checkpoint of healthy node `n` at time `t` has
/// member 3 present in.
fn windows_with_member_3(outcome: &oa_node_check::sim::run::Outcome, n: usize, t: u64) -> usize {
    let cover = outcome
        .record
        .published
        .range((n, LaneKind::Compare, 0)..=(n, LaneKind::Compare, u64::MAX))
        .flat_map(|((_, _, w), v)| {
            v.iter()
                .filter(|p| p.time <= t)
                .map(move |p| (*w, p.time, p.cover.clone()))
        })
        .max_by_key(|(w, time, _)| (*w, *time))
        .map(|(_, _, cover)| cover)
        .unwrap();
    (0..70u64)
        .filter(|i| cover.get(*i).is_some_and(|c| c.present & 8 != 0))
        .count()
}

/// The time the first of healthy nodes 1 and 2 named member 0 for a compute fault.
fn first_naming(outcome: &oa_node_check::sim::run::Outcome) -> u64 {
    outcome
        .record
        .notices
        .iter()
        .filter(|(_, n, notice)| {
            (*n == 1 || *n == 2) && matches!(notice, Notice::Compute { member: 0, .. })
        })
        .map(|(t, _, _)| *t)
        .min()
        .unwrap()
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_gives_a_whole_memory_of_summaries_at_once_costs_one_revision() {
    // Derivation: member 3 gives no summary of any window from the start to 345 s (69 windows
    // of 5 s are ready by then, and the nodes keep 64: a plan with a member that hoards has a
    // memory of `KEEP_WINDOWS`, and a run of 510 s). The three honest nodes adopt each window
    // without it after the 10 s wait. At 345 s it gives, to each peer at once, a valid first
    // summary of each of the 64 windows the peer still holds, each peer in an order of its own
    // (odd peers backwards, each from another window). Each is for a window of its own, and the
    // bucket of a member holds a summary for each of the 64 windows a node keeps and the 5 it
    // takes ahead (`summary_budget`), so every node keeps every one on arrival: they hold the
    // same member set of every window from the first checkpoint after, and nothing is held back
    // for the 240 ticks that a bucket of 16 took to give them back. The honest nodes revise
    // the 64 windows once (at the toy's 2 windows a tick, 32 ticks of waiting to revise again,
    // which a compute fault at node 0 from 360 s waits out), and name it within `flood_lag_ms` of
    // the burst. With a bucket of 16, 40 of the 64 windows differ 5 s after it and the nodes name
    // node 0 at 588 s.
    let release = 345_000u64;
    let outcome = run_plan(&hoard_plan(false, 0), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(!said_budget(&outcome), "a bucket ran out");
    assert_eq!(windows_apart(&outcome, release - 1_000), 0);
    for n in 0..3 {
        assert!(
            windows_with_member_3(&outcome, n, release + 60_000) >= 60,
            "node {n}"
        );
    }
    let bound = flood_lag_ms(64, 2);
    let settled = settled_after(&outcome, release);
    assert!(
        settled <= bound,
        "{settled} ms to hold one member set of every window"
    );
    let named = first_naming(&outcome);
    assert!(named > 360_000, "named at {named}");
    assert!(
        named <= release + bound,
        "named at {named}, {} after the burst",
        named - release
    );
}

/// The windows member 3 is void in, by the notices of healthy node `n`, as numbers from the first.
fn windows_void_of_member_3(outcome: &oa_node_check::sim::run::Outcome, n: usize) -> Vec<u64> {
    let first = ToyScenario { seed: 0, crowd: 0 }.first_window();
    let mut windows: Vec<u64> = outcome
        .record
        .notices
        .iter()
        .filter(|(_, node, _)| *node == n)
        .filter_map(|(_, _, notice)| match notice {
            Notice::Voided { member: 3, window } => Some(window - first),
            _ => None,
        })
        .collect();
    windows.sort_unstable();
    windows
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_gives_a_whole_memory_of_summaries_two_ways_is_void_for_them_and_costs_one_revision(
) {
    // Derivation: the same hoard, but in half the windows member 3 gives its odd-numbered peers
    // one report more than the others (two summaries, A to some and B to others), for every
    // window it hoarded, those older than the memory of the peers too. It is void for each of
    // them, which the nodes find by what they pass on to one another in the session that
    // member 3's own question opens at 341 s (and, were there none, by the search of
    // OA-NOD-032), with a proof of two headers charged to the bucket for proofs. The mix of
    // the plan's seed makes 30 of the first 70 windows such a window; the 28 hoarded (windows
    // 0 to 68) are void at all three healthy nodes, the oldest of them (window 4) older than
    // the 64 windows the nodes keep, and the 5 oldest windows are the same at all three.
    // The healthy nodes hold the same member sets from the first checkpoint after the burst, and node 0 is
    // named within `flood_lag_ms` of the burst (the same bound as with one
    // summary).
    let release = 345_000u64;
    let outcome = run_plan(&hoard_plan(true, 0), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let seen: Vec<Vec<u64>> = (0..3)
        .map(|n| windows_void_of_member_3(&outcome, n))
        .collect();
    assert_eq!(seen[0].len(), 28, "{seen:?}");
    assert!(seen.iter().all(|v| *v == seen[0]), "{seen:?}");
    assert!(seen[0].contains(&4), "the window older than memory");
    let times: Vec<u64> = (release + 10_000..=release + 120_000)
        .step_by(1_000)
        .collect();
    assert!(times.iter().all(|t| windows_apart(&outcome, *t) == 0));
    let named = first_naming(&outcome);
    assert!(
        named > 360_000 && named <= release + flood_lag_ms(64, 2),
        "named at {named}"
    );
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_gives_a_whole_memory_of_summaries_in_two_halves_30_seconds_apart_costs_two_revisions(
) {
    // Derivation: the same hoard, the older 32 of its windows at 345 s and the newer 32 at 375 s.
    // Each half is taken in full on arrival, so the nodes hold one member set of every window
    // after each, and node 0, which computes wrong from 360 s, is named within `flood_lag_ms` of
    // the second half, the last value of member 3.
    let (first_half, second_half) = (345_000u64, 375_000u64);
    let outcome = run_plan(&hoard_plan(false, 30_000), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for t in (first_half + 10_000..=second_half + 120_000).step_by(1_000) {
        assert_eq!(windows_apart(&outcome, t), 0, "at {t} ms");
    }
    for n in 0..3 {
        assert!(
            windows_with_member_3(&outcome, n, second_half + 40_000) >= 60,
            "node {n}"
        );
    }
    let named = first_naming(&outcome);
    assert!(
        named > 360_000 && named <= second_half + flood_lag_ms(64, 2),
        "named at {named}"
    );
}

// REQ: OA-NOD-020
#[test]
fn a_value_that_reaches_a_healthy_node_only_inside_a_proof_is_an_arrival() {
    // Derivation: member 3 of four gives the odd peers (node 1) a summary of each window and the
    // others (nodes 0 and 2) another, for the whole run: two values for each window. A node
    // that holds one and is sent the other is void for the window, and tells whoever sends it
    // the summary a node has not got by sending the proof instead of the summary: the proof of
    // two headers is the only way the other value reaches that node. Each of the three healthy
    // nodes is handed both values of each window, one directly or as a summary and the other
    // directly, as a summary or in the proof, so the record has 2 values * 3 nodes = 6 arrivals
    // for each of the first 30 windows. With the arrivals in proofs left out, windows have 4 or
    // 5.
    let plan = lying_plan(
        4,
        vec![Fault::TwoSummaries {
            node: 3,
            from: 0,
            to: WHOLE_RUN,
        }],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    let first = ToyScenario {
        seed: plan.seed,
        crowd: 0,
    }
    .first_window();
    for w in first..first + 30 {
        let count = outcome
            .record
            .arrivals
            .range((3, w, [0u8; 32], 0u32, 0usize)..=(3, w, [0xffu8; 32], u32::MAX, 2usize))
            .filter(|((_, _, _, _, receiver), _)| *receiver < 3)
            .count();
        assert_eq!(count, 6, "window {}", w - first);
    }
}

/// Four members of which member 3 gives two summaries of every window (odd peers, node 1, one
/// report more than the others) for the whole run, and node 1 is cut off from nodes 0 and 2 from
/// `from` to `to` ms, with the nodes keeping `keep` windows (None: the scenario's own, 6).
fn cut_off_plan(keep: Option<u64>, from: u64, to: u64, run_ms: u64) -> Plan {
    let mut faults = vec![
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
    ];
    if let Some(keep) = keep {
        faults.push(Fault::Memory { keep, run_ms });
    }
    Plan {
        seed: 21,
        members: 4,
        faults,
    }
}

/// The healthy nodes' checks (n) and (i) failures of an outcome, as letters.
fn failed_letters(outcome: &oa_node_check::sim::run::Outcome) -> Vec<char> {
    let mut letters: Vec<char> = outcome.failures.iter().map(|f| f.check).collect();
    letters.sort_unstable();
    letters.dedup();
    letters
}

/// What node `node` ended with, window by window: the last checkpoint it published for each of
/// the last windows of the feed and the cover of it.
fn ended_with(outcome: &oa_node_check::sim::run::Outcome, node: usize) -> Vec<(u64, String)> {
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    (first + REQUIRED_WINDOWS - 12..first + REQUIRED_WINDOWS)
        .map(|w| {
            let last = outcome
                .record
                .published
                .get(&(node, LaneKind::Compare, w))
                .and_then(|v| v.iter().max_by_key(|p| (p.cover.weight(), p.time)));
            (w, format!("{:?}", last.map(|p| (&p.body, &p.cover))))
        })
        .collect()
}

// REQ: OA-NOD-032
#[test]
fn a_node_that_crashes_at_any_tick_of_a_replay_ends_with_the_checkpoints_of_one_that_did_not() {
    // Derivation: node 1 is cut off from nodes 0 and 2 for 60 s with a memory of 6 windows, so
    // when the cut-off heals it goes back to windows older than its memory and replays them in a
    // second lane, 2 windows a tick, which takes some seconds. The replay writes nothing to the
    // log until the lanes are exchanged, so a node that stops at any second of it restarts with
    // the log it had before the replay began, replays that, and does the revision over again: the
    // run is the same plan with a crash of node 1 at each second from the first slice of the
    // replay to the exchange (and one before and after), and each ends with the checkpoints,
    // and covers, that node 1 had in the run without a crash for the last windows of the feed,
    // and passes every check. (That nothing is written, published or changed before the exchange
    // is held by `a_replay_changes_nothing_the_node_holds_or_says_until_the_lanes_are_exchanged`
    // in `tests/machine.rs`.)
    let plan = cut_off_plan(None, 20_000, 80_000, 250_000);
    let base = run_plan(&plan, Bugs::none()).unwrap();
    assert!(base.failures.is_empty(), "{:?}", base.failures);
    let spans = {
        let mut spans = Vec::new();
        let mut open: Option<u64> = None;
        for (t, n, notice) in &base.record.notices {
            if *n != 1 {
                continue;
            }
            match notice {
                Notice::Replay { .. } => {
                    open.get_or_insert(*t);
                }
                Notice::Revised { .. } => {
                    if let Some(from) = open.take() {
                        spans.push((from, *t));
                    }
                }
                _ => {}
            }
        }
        spans
    };
    let (from, to) = spans
        .iter()
        .copied()
        .max_by_key(|(a, b)| b - a)
        .expect("node 1 replays after the heal");
    assert!(to - from >= 5_000, "a replay of {} ms", to - from);
    let want = ended_with(&base, 1);
    let mut crashes = 0;
    for at in (from.saturating_sub(1_000)..=to + 1_000).step_by(1_000) {
        let mut with_crash = plan.clone();
        with_crash.faults.push(crash(1, at, 2_000, 1_000, false));
        let outcome = run_plan(&with_crash, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
        assert_eq!(ended_with(&outcome, 1), want, "crash at {at} ms");
        crashes += 1;
    }
    assert!(crashes >= 7, "{crashes} crashes");
}

// REQ: OA-NOD-032
#[test]
fn two_summaries_held_on_the_two_sides_of_a_cut_off_longer_than_the_memory_are_found_after_it_heals(
) {
    // Derivation: member 3 gives node 1 a summary of each window with one report more than it
    // gives nodes 0 and 2 (A to the even peers, B to the odd), for the whole run, and node 1 is
    // cut off from nodes 0 and 2 for longer than the nodes keep: 60 s against 6 windows (30 s),
    // and 380 s against 64 windows (320 s). Each side holds one of the two summaries of every
    // window of the cut-off and never sees the other, with the same members in every window.
    // When the cut-off heals the windows older than the memory are not asked for by anyone
    // (the covers are equal) and the two sides' records differ for good: with the search that
    // does not look older than memory (`Bug::NoOldSearch`) check (n) fails, naming the
    // first window of the lie, and check (i) fails for the newest windows. With the search
    // every healthy node ends with member 3 void in every window of the lie, and nothing fails,
    // within `heal_bound` of the end of the cut-off (check (n) holds the records to the bound).
    for (keep, from, to, run_ms) in [
        (None, 20_000, 80_000, 250_000),
        (Some(64), 20_000, 400_000, 700_000),
    ] {
        let plan = cut_off_plan(keep, from, to, run_ms);
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{keep:?}: {:?}",
            outcome.failures
        );
        // No honest peer is said to hold a record that its summaries do not make.
        assert!(
            outcome
                .record
                .notices
                .iter()
                .all(|(_, _, n)| !matches!(n, Notice::Record { .. })),
            "{keep:?}: a peer was blamed"
        );
        let seen: Vec<Vec<u64>> = (0..3)
            .map(|n| windows_void_of_member_3(&outcome, n))
            .collect();
        assert!(seen.iter().all(|v| *v == seen[0]), "{keep:?}: {seen:?}");
        assert!(seen[0].len() >= 30, "{keep:?}: {}", seen[0].len());
        assert!(
            seen[0].contains(&1),
            "{keep:?}: the first window of the lie is void"
        );
        let broken = run_plan(&plan, Bugs::none().with(Bug::NoOldSearch)).unwrap();
        let letters = failed_letters(&broken);
        assert!(letters.contains(&'n'), "{keep:?}: {:?}", broken.failures);
    }
}

// REQ: OA-NOD-032
#[test]
fn a_hoard_of_two_summaries_for_three_hundred_windows_is_found_and_costs_one_revision() {
    // Derivation: member 3 gives no summary of any window for 1,500 s (300 windows of 5 s, the
    // nodes keep 64) and then gives each peer a valid first summary of each, node 1 (odd) one
    // report more than nodes 0 and 2 in half the windows, and node 0 computes wrong from
    // 1,515 s. A node refuses a summary of a window older than its memory except in a block of
    // its log that a session holds (the one member 3's own question opens: the block of 64
    // windows that holds the newest of the old ones, 192 to 255), so the windows older than 192
    // are told to no one, and the windows within memory (the newest 64 of the 300 that have come
    // by then) and those of the block are given and taken on arrival, by the bucket of 69.
    // The nodes hold the same member set of every window within `flood_lag_ms` of the burst
    // (one revision of 64 windows) and name node 0 within that; no
    // bucket runs out. The void windows are the same at the three nodes, and there is one
    // for each window of the 64 in memory that has two summaries.
    let release = 1_500_000u64;
    // Five members: with four, the liar and the node that computes wrong are half of the list and
    // nobody is named.
    let plan = Plan {
        seed: 9,
        members: 5,
        faults: vec![
            Fault::Hoard {
                node: 3,
                from: 0,
                to: release,
                two: true,
                split_ms: 0,
            },
            Fault::Compute {
                node: 0,
                from: release + 15_000,
            },
            Fault::Memory {
                keep: 64,
                run_ms: 1_700_000,
            },
        ],
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(!said_budget(&outcome), "a bucket ran out");
    let seen: Vec<Vec<u64>> = (0..3)
        .map(|n| windows_void_of_member_3(&outcome, n))
        .collect();
    assert!(seen.iter().all(|v| *v == seen[0]), "{seen:?}");
    assert!(
        seen[0].len() >= 20 && seen[0].iter().all(|w| *w >= 192),
        "{seen:?}"
    );
    let bound = flood_lag_ms(64, 2);
    let settled = settled_after_of(&outcome, release, 300);
    assert!(settled <= bound, "{settled} ms to hold one member set");
    let named = first_naming(&outcome);
    assert!(
        named > release + 15_000 && named <= release + bound,
        "named {} after the burst",
        named - release
    );
}

/// The nodes that said a peer's record was not what its summaries make.
fn record_notices(outcome: &oa_node_check::sim::run::Outcome) -> Vec<(u64, usize)> {
    outcome
        .record
        .notices
        .iter()
        .filter_map(|(t, node, notice)| match notice {
            Notice::Record { .. } => Some((*t, *node)),
            _ => None,
        })
        .collect()
}

// REQ: OA-NOD-032
#[test]
fn a_node_that_restarts_while_cut_off_settles_the_windows_it_owes_and_the_search_blames_no_honest_peer(
) {
    // Derivation: seed 1172 of the sweep with 4 faults left: node 1 cut off from nodes 0 and 2
    // from 35.0 s to 95.4 s, it crashes at 86.6 s for 8.4 s, and member 3 gives two summaries of
    // each window from 13.2 s to 105.4 s. Node 1 restarts with snapshots of the windows its
    // log held, so the revision after the search voids windows older than memory goes
    // back to the first window it can and not "deep": the windows it owed a revision of were
    // then never struck off, the node was not settled and began no search for the rest, and
    // window 18 was never voided at node 1 (check (i) at the end of the run, 171 and 170
    // member-windows). With the windows struck off by any revision the three healthy nodes
    // hold the same members in every window. No peer is blamed (`Notice::Record`) in this run:
    // a node that was cut off asked nobody while its claims were old, and an honest peer
    // whose record moved while it was asked begins again before it blames.
    let plan = Plan::generate(1172).without(&[0, 2, 3, 4, 5, 6, 7]);
    let text = plan.to_string();
    assert!(text.contains("crash n1 at 86586 ms"), "{text}");
    assert!(
        text.contains("two summaries n3 from 13172 ms to 105351 ms"),
        "{text}"
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(
        record_notices(&outcome).is_empty(),
        "{:?}",
        record_notices(&outcome)
    );
}

// REQ: OA-NOD-032
#[test]
fn a_question_asked_again_over_slow_links_is_answered_twice_and_the_second_answer_blames_nobody() {
    // Derivation: seed 3898 of the 6,400 failed (m) at the first build of the search. Five members,
    // one of them (n1) signing two summaries in half the windows (a flooder), and every link
    // slower by 2.4 s from 40 s to 79 s, so longer than the 3 ticks after which a question is
    // asked again. A node asked a peer for 7 windows, asked again, and got the answer to it twice;
    // between the two it had gone on to the next question, 2 windows, so the second copy came for
    // another shape and was held to be nonsense: the honest peer was blamed and not searched
    // with for 80 ticks, nobody found the difference in windows still in memory until the deep
    // read of 143 s, and the nodes held different records for 70 s. An answer that is not for the
    // question is not taken. Nothing fails, nobody is blamed (no `Record` notice) and the first
    // window found is void at every healthy node well before the first deep read.
    let plan = Plan::generate(3898).without(&[0, 1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 13]);
    let text = plan.to_string();
    assert!(text.contains("flood n1 from 4034 ms"), "{text}");
    assert!(text.contains("delay all links 40444..79341 ms"), "{text}");
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert!(record_notices(&outcome).is_empty());
    let first = ToyScenario { seed: 0, crowd: 0 }.first_window();
    let void_of_6 = outcome
        .record
        .notices
        .iter()
        .filter(|(_, node, n)| {
            *node != 1 && matches!(n, Notice::Voided { member: 1, window } if *window == first + 6)
        })
        .map(|(t, _, _)| *t)
        .max();
    assert!(void_of_6.is_some_and(|t| t < 100_000), "{void_of_6:?}");
}

fn named_at(outcome: &oa_node_check::sim::run::Outcome, node: usize, member: usize) -> Option<u64> {
    outcome
        .record
        .notices
        .iter()
        .find(|(_, n, notice)| {
            *n == node && matches!(notice, Notice::Compute { member: m, .. } if *m == member)
        })
        .map(|(t, _, _)| *t)
}

// REQ: OA-NOD-030
#[test]
fn a_node_cut_off_from_one_wrong_member_names_both_when_three_of_five_hold_the_other_claim() {
    // Derivation: five members, two that compute wrong the same way (n0 and n4) from the start
    // and three that are right, one of which (n1, or n3) cannot hear n4 for 60 s; the others,
    // which hear both, pass n4's claim on to it. The list is five and three right claims are
    // more than half of it, so every node, the one cut off included, names n0 and n4 and nobody
    // else, whatever it hears and when (the node cut off from n4 counts it in the list while it
    // is not heard). A rule that needed more than three of five would name nobody (the bug-free
    // run is the same plan with the rule held at four, which the mutation test of this change
    // shows names none); one that left the unheard out of the list would still name both.
    for plan in [plan_128(), plan_2150()] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{}: {:?}",
            plan.seed,
            outcome.failures
        );
        for node in 0..5 {
            assert_eq!(
                named_by(&outcome, node),
                vec![0, 4],
                "{} n{node}",
                plan.seed
            );
        }
    }
}

// REQ: OA-NOD-030
#[test]
fn a_node_heard_after_a_cut_off_names_the_two_wrong_members_it_took_a_majority_against() {
    // Derivation: five members, n4 and n0 compute wrong, n1 cut off from the other four from
    // 22.8 s to 64.7 s. The other four name n0 and n4 as they go (three right against two wrong
    // is a majority of five), and n1 names both as soon as it hears the claims after the heal,
    // which is the same claim set; nobody is named that is right, and nobody is waited for.
    let outcome = run_plan(&plan_1309(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..5 {
        assert_eq!(named_by(&outcome, node), vec![0, 4], "n{node}");
    }
    let at = named_at(&outcome, 1, 0).unwrap();
    assert!(at < 75_000, "{at}");
}

// REQ: OA-NOD-030
#[test]
fn two_wrong_of_five_are_named_by_every_node_with_the_one_honest_node_cut_from_two_others() {
    // Derivation: five members, n2 and n1 compute wrong the same way and n0, n3 and n4 are
    // right; n0 cannot hear n3 or n4 for 69 s, which leaves it its own claim and the two wrong
    // ones, with the others' claims passed on by n1 and n2 (not at all, for what they would
    // pass on are their own). Of five the right claim has three holders (counting the two not
    // heard, which the others hold) for every node but n0, which holds one against two and
    // names nobody until the heal; every node ends with 1 and 2 named and no honest node named.
    let outcome = run_plan(&plan_3195(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..5 {
        assert_eq!(named_by(&outcome, node), vec![1, 2], "n{node}");
    }
}

// REQ: OA-NOD-030
#[test]
fn a_node_that_cannot_hear_either_wrong_member_for_a_stretch_still_names_both_of_five() {
    // Derivation: five members, n0 and n1 compute wrong the same way; n2 cannot hear either
    // of them for 63 s and is cut off from everyone from 74.5 s to 88.1 s. It has their claims of
    // each window from n3 and n4, which pass them on, and it holds its own with theirs: three
    // of five against two. When the partition heals the relays of the window it missed come one
    // at a time, and a node that had waited for each member to be heard would name the first at
    // once and find a split when the second came. The majority is of the list, five, whoever has
    // been heard: n2 names both, the others do too, and nothing is ever undone.
    let outcome = run_plan(&plan_4016(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..5 {
        assert_eq!(named_by(&outcome, node), vec![0, 1], "n{node}");
    }
}

// REQ: OA-NOD-030
#[test]
fn two_wrong_of_four_are_named_by_nobody_and_the_difference_is_said() {
    // Derivation: four members, two of which compute wrong the same way. The list is four and
    // the right claim has two holders, which is half and not more than half; the wrong claim has
    // two holders as well. Nobody may be named: if member A's claim were taken for the right
    // one, the honest members would be the ones named. The difference is published as soon as
    // it is seen (a split), at every node, in a plan where one of the honest nodes is cut from
    // one wrong member for most of the run and one of the nodes is down for a stretch (10,502,
    // 11,216: a rule that waited for the members not heard named an honest node).
    for plan in [plan_10502(), plan_11216()] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{}: {:?}",
            plan.seed,
            outcome.failures
        );
        for node in 0..4 {
            assert_eq!(
                named_by(&outcome, node),
                Vec::<usize>::new(),
                "{} n{node}",
                plan.seed
            );
        }
        assert!(outcome
            .record
            .notices
            .iter()
            .any(|(_, _, n)| matches!(n, Notice::Split { .. })));
    }
}

// REQ: OA-NOD-030
#[test]
fn a_member_void_for_a_window_is_left_out_of_the_list_and_a_naming_of_half_is_not_made() {
    // Derivation: five members, n4 and n0 compute wrong the same way, n2 and n3 are right, and
    // n1 is right too but gives two summaries of each window for most of the run (and drips
    // them), so every honest node holds the proof that it is void for those windows. The list
    // for such a window is four (n1 is left out), the right claim has two holders and the wrong
    // one two, half and not more: nobody is named there. For a window n1 is not void for (the
    // last ones, after it stops at 121 s) the list is five and three right claims are
    // a majority: n4 and n0 are named, by every node but n1, which names them for all. n1 does
    // not void itself and counts itself, n2 and n3: it names for every window.
    let outcome = run_plan(&plan_12284(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario { seed: 0, crowd: 0 }.first_window();
    for (_, node, notice) in &outcome.record.notices {
        if let Notice::Compute { window, .. } = notice {
            assert!(
                *node == 1 || *window >= first + 23,
                "n{node} named in window {window}"
            );
        }
    }
    for node in [0, 2, 3, 4] {
        assert_eq!(named_by(&outcome, node), vec![0, 4], "n{node}");
    }
}

// REQ: OA-NOD-030
#[test]
fn a_node_that_must_fetch_reports_it_lost_for_a_window_long_adopted_does_so() {
    // Derivation: seed 5969. n4 is cut off from the other four for 62 s (27 s to 89 s) with a
    // memory of 6 windows (30 s), n1 computes wrong from 45 s, and at 91 s a bit flips in a report
    // n4 holds. n4 reads its log for the windows it missed and has what it needs; the flip makes
    // 8 reports of window 2 fail their check. Going back over all windows (the revision is deep, from the first) waits for
    // every window to have its reports, and only the windows that are stale were asked for them:
    // window 2 is not stale, so nobody asked for its reports and the revision waited for the next
    // read of the log, 80 s later, naming n1 at 204 s, 24 s after the bound. A window that keeps
    // the revision from going back is asked for its reports, like one that is stale; n4 names n1
    // at 93 s.
    // (The plan is written out: the generator has changed since, and the salts of the link
    // faults are not the seed's.)
    let outcome = run_plan(&plan_5969(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let at = named_at(&outcome, 4, 1);
    // 101 s: the revision of the windows goes on in a second lane, a few windows a tick, and ends
    // some seconds after the one that went back at once; the old fault named n1 at 204 s.
    assert!(at.is_some_and(|t| t < 120_000), "{at:?}");
}

// REQ: OA-NOD-020
#[test]
fn a_node_whose_set_is_repaired_only_after_the_windows_left_its_memory_is_not_asked_to_name_from_them(
) {
    // Derivation: seed 2996. n3 is cut off from n0, n2 and n4 from 19.6 s to 73.4 s (and from
    // everyone from 33 s to 58.7 s), with n1, which gives it another summary of each window than
    // the others (it floods), for company. n2 computes wrong from 49 s until it replays at 75 s;
    // its claims of windows 6 to 11 reach n3 at 60 s through n1, but n3's own set is not the
    // others' (n1's other summary), and only after 73.4 s can it reach a node that can show the
    // two summaries. It does at 75.08 s (the search, 1.7 s after the heal), and by then window 6
    // had left its memory two seconds before the heal. n2's claims are right again by 78 s.
    // A node whose own claim of a window has other inputs than the member's does not name from
    // it (the claim is not counted), so (b) does not ask it to. n3's final own claim of window 6
    // still differs although the sets end equal (check (n)): the claim is never published again
    // after the revision of 75 s, for the window had left its memory, so the old claim stays the
    // last one it published of it. The search of n3 (OA-NOD-032) finds member 1 void in window
    // 17 and after by 110 s.
    // (The plan is written out: the generator has changed since.)
    let plan = plan_2996();
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario { seed: 0, crowd: 0 }.first_window();
    let found = outcome.record.notices.iter().any(|(t, n, notice)| {
        *n == 3
            && *t < 110_000
            && matches!(notice, Notice::Voided { member: 1, window } if *window == first + 17)
    });
    assert!(found, "n3 found window 17 late or not at all");
    // The claim of window 6 that n3 holds last was published at 78.1 s, before its revisions of
    // 80.0 s and 87.1 s that went back over the window: a revision does not publish again a window
    // older than memory, so the claim is one of other inputs than the others', though the sets
    // end equal.
    let at = |node: usize| {
        outcome
            .record
            .published
            .get(&(node, LaneKind::Compare, first + 6))
            .and_then(|v| v.iter().max_by_key(|p| p.time))
            .unwrap()
    };
    assert!(at(3).time < 80_000);
    assert_ne!(at(3).body.inputs, at(0).body.inputs);
    assert!(outcome.record.notices.iter().any(|(t, n, notice)| {
        *n == 3
            && *t > 80_000
            && matches!(notice, Notice::Revised { from, to, .. } if *from <= first + 6 && first + 6 <= *to)
    }));
}

/// Whether `node` said a difference (a split or a disagreement) of any comparison window.
fn said_by(outcome: &oa_node_check::sim::run::Outcome, node: usize) -> bool {
    outcome.record.notices.iter().any(|(_, n, notice)| {
        *n == node && matches!(notice, Notice::Split { .. } | Notice::Disagree { .. })
    })
}

// REQ: OA-NOD-030
#[test]
fn a_flip_that_reached_one_node_is_named_by_it_and_said_by_the_others_that_could_not_decide() {
    // Derivation: five members; n2 has a bit flip in its state at 42.9 s and is down at 53.9 s
    // for 5.6 s; n0 gives two summaries of each window from 30.7 s (void for them at the others,
    // so their list is four, and n0, which does not void itself, counts five); n1 is cut from
    // n2, n3 and n4 from 35.7 s to 105.2 s. Node 0 holds the right claims of 1, 3 and 4 against
    // n2's (four of five) and names n2. Nodes 3 and 4 hold two right claims of a list of four,
    // which is half and not more than half (n1 is not heard): they say the claims disagree and
    // name nobody. Node 1 hears none of the three, so it has no wrong claim to name. Nobody
    // honest is named.
    let outcome = run_plan(&plan_7940(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(named_by(&outcome, 0), vec![2]);
    for node in [1, 3, 4] {
        assert!(!named_by(&outcome, node).contains(&0), "n{node}");
        assert!(!named_by(&outcome, node).contains(&1), "n{node}");
    }
}

// REQ: OA-NOD-030
#[test]
fn a_flip_with_the_node_that_floods_and_one_cut_off_names_nobody_honest() {
    // Derivation: five members; n4 has a bit flip in its state at 59 s, n1 floods from 28.7 s
    // (void for the windows it gives two summaries of), and n3 is cut from all the others from
    // 37.6 s to 80.8 s. For a window n1 is void for the list is four, of which n0 and n2 hold the
    // right claim and n3 is not heard: half, so nobody is named and n0, n2 and n4 say the
    // claims disagree. Nobody is named at all, and nobody honest in any case.
    let outcome = run_plan(&plan_8631(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..5 {
        assert!(!named_by(&outcome, node).iter().any(|m| *m != 4), "n{node}");
    }
}

// REQ: OA-NOD-030
#[test]
fn a_wrong_claim_that_is_held_by_one_of_three_is_not_named_before_the_others_are_heard() {
    // Derivation: three members; n2 has a bit flip in its state at 64.0 s, n0 is down from 65.2 s
    // for 18.6 s, and n1 and n2 are cut from n0 from 74.3 s to 113.8 s. Window 358938011 was
    // published by n1 and n2 at 65.2 s with n2's state wrong. n0's claim of it, the right one,
    // was sent at 83.8 s, after its restart, and reached them at 114.8 s, when the window had left
    // their memory. Node 1 holds one right claim of three, which is not more than half: it says
    // the claims disagree and names nobody, as node 2 does. Check (b) counts, for a node, only
    // the claims that reached it while the window was in its memory, so it demands no naming here.
    let outcome = run_plan(&plan_11296(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    // Window 11 itself is named by nobody: the nodes that hold it hold one right claim of three.
    // (The windows after it, once the nodes hold one set, are named by every node: n2 is the
    // one that computes wrong, so nobody honest is named.)
    let window = 358_938_011;
    for (_, node, notice) in &outcome.record.notices {
        if let Notice::Compute { window: w, .. } = notice {
            assert!(*w != window, "n{node} named in window 11");
        }
    }
    for node in 0..3 {
        assert!(named_by(&outcome, node).iter().all(|m| *m == 2), "n{node}");
    }
    assert!(said_by(&outcome, 1) && said_by(&outcome, 2));
}

// REQ: OA-NOD-030
#[test]
fn a_flip_and_a_crash_of_the_same_node_with_a_third_cut_off_is_named_where_a_majority_holds() {
    // Derivation: five members; n1 has a bit flip in its state at 47.0 s and is down from 59.6 s
    // for 6.8 s; n0 gives two summaries of each window (void for them at the others); n3 is cut
    // from n2, n4 and n1 for most of a minute and a half. For a window n0 is void for the list
    // is four, of which n2 and n4 hold the right claim and n3 is not heard: half, so n2 and n4
    // say the claims disagree and name nobody. Node 0, which does not void itself, holds the right
    // claims of 2, 3 and 4 and names n1; node 3 hears none of them. Nobody honest is named.
    let outcome = run_plan(&plan_12348(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(named_by(&outcome, 0), vec![1]);
    for node in 1..5 {
        assert!(!named_by(&outcome, node).iter().any(|m| *m != 1), "n{node}");
    }
}

// REQ: OA-NOD-030
#[test]
fn a_node_cut_off_is_not_asked_to_name_from_claims_that_reach_it_after_the_window_left_its_memory()
{
    // Derivation: four members, n0 and n1 compute wrong the same way from the start, and n3 is
    // cut from the other three from 18.1 s to 62.5 s. Window 358938002 is ready at 30 s and
    // n3 publishes its own claim at 30.1 s; the claims of the others for it reach n3 at 64 s,
    // when the window left its memory (6 windows of 5 s, 45 s) long before. n3 held one claim
    // of the four at the time and counted none of the others, so it had nothing to say or name
    // from, and check (b) asks neither of it: a claim that arrives after that does not count.
    let mut faults = compute(&[1, 0]);
    faults.extend(cut(3, &[0, 1, 2], 18_051, 62_466));
    let outcome = run_plan(&written(2538, 4, faults), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-020
#[test]
fn a_node_that_names_its_own_claim_before_it_is_sent_is_judged_by_what_the_others_held() {
    // Derivation: a node that computes wrong, or has a flipped state, is the one that finds its
    // own claim the odd one and names itself. Its claim is in memory when it names, and may never
    // reach the record (the node stops before the sync ends, or a slow disk puts the sync after
    // later claims, which by then are the right ones): check (b) cannot judge such a naming by the
    // claim the record holds of the node, and judges it by the claims the others held. (1) Five
    // members, n1 computes wrong and stops at 66.7 s, with the claim of window 358938011 in
    // memory: it names itself, and 3 of the other 4 hold the other state. (2) Four members, n1
    // has a flip in its state at 53.0 s and a slow disk from 98.7 s, and n3 is cut from all from
    // 32.9 s to 105.5 s: n1 names itself at 106.3 s on the claims of n0, n2 and n3, which
    // arrive before its own claim of the window is synced (at 109.2 s) and is right.
    let mut one = compute(&[1]);
    one.push(crash(1, 66_749, 8_878, 725, false));
    one.push(Fault::Reorder {
        scope: Scope::All,
        from: 48_981,
        to: 76_729,
        permille: 155,
        extra_ms: 672,
        salt: 5,
    });
    let mut two = vec![
        Fault::SlowDisk {
            node: 1,
            from: 98_689,
            to: 118_154,
            latency_ms: 1_220,
        },
        flip_state(1, 53_016),
    ];
    two.extend(cut(3, &[0, 1, 2], 32_947, 105_472));
    for plan in [written(1008028, 5, one), written(1009173, 4, two)] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{}: {:?}",
            plan.seed,
            outcome.failures
        );
        assert!(named_by(&outcome, 1).contains(&1), "{}", plan.seed);
    }
}

// REQ: OA-NOD-020
#[test]
fn check_i_holds_the_windows_every_node_still_has_in_memory_and_not_those_one_node_dropped() {
    // Derivation: five members, n0 dead from 19.3 s, n1 gives partial reports all the run, and
    // n1, n2 and n4 are cut from n0 and n3 from 56.8 s to 80.4 s. At the end the nodes went back
    // over the lane at 236 s (n2, which had adopted up to window 41) and at 240 s (n3 and n4,
    // up to 42). A revision publishes a window only if the node still holds it: n2 published
    // window 358938036 again, and n3 and n4, which had dropped it when they adopted one window
    // more, did not, so their last claim of it was older (110 and 112 member-windows against
    // 115). Check (i) held the windows from the oldest end less `keep`; it holds those every node
    // still has, from the newest end less `keep`.
    let plan = written(
        1007848,
        5,
        vec![
            Fault::Clock {
                node: 2,
                skew_ms: -882,
                drift_ppm: -138,
            },
            Fault::Partition {
                side: 0b10110,
                from: 56_841,
                to: 80_356,
            },
            Fault::Dead {
                node: 0,
                at: 19_315,
            },
            Fault::PartialReports {
                node: 1,
                from: 642,
                to: WHOLE_RUN,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-020
#[test]
fn a_restarted_node_trusted_at_its_twelfth_match_is_not_failed_for_the_windows_it_adopted_after() {
    // Derivation: three members; n2 stops at 20.1 s and restarts at 28.6 s, n0 stops at 75.1 s
    // for 12.8 s and n1 has a flip in its state at 82.2 s. The node counts matches window by
    // window in order and is trusted at the twelfth, at 89.1 s; the windows it adopted between
    // that and the 89.1 s have no two peers that agree (n0 is down and n1 is wrong), and check
    // (f) took the run at the end of the windows adopted, which is nothing, for the run that
    // trusted it, which is twelve.
    let plan = written(
        2011297,
        3,
        vec![
            crash(2, 20_120, 8_510, 17, false),
            crash(0, 75_101, 12_816, 326, true),
            flip_state(1, 82_229),
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-032, OA-NOD-038
#[test]
fn a_value_for_a_window_older_than_memory_has_the_nodes_go_back_to_a_snapshot_near_it_and_check_m_allows_it(
) {
    // Derivation: four members; n0 floods summaries from 11.6 s to the end; a partition of n1
    // and n3 from n0 and n2 (85.4 s to 120 s); slow disk at n0. After the heal n0's summaries
    // for windows older than the 6 the nodes keep come late. Before the snapshots behind memory
    // (OA-NOD-038) each healthy node went back to the start of the lane and replayed 26 windows
    // (13 ticks), and the next revision waited for it, which the bound of check (m) counts (the
    // wait of the largest revision a healthy node began in the bound). Now each goes back to the
    // snapshot kept for its age at or before window 15, the first that changed, and replays
    // from there: 7 windows at n1 and n3 and 16 at n2, none from the start, and every check
    // passes.
    let outcome = run_plan(&plan_12514(), Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    let old: Vec<(usize, u64, u64)> = outcome
        .record
        .notices
        .iter()
        .filter_map(|(_, n, notice)| match notice {
            Notice::Revised { from, replayed, .. }
                if *n != 0 && *from == first + 15 && *replayed > 0 =>
            {
                Some((*n, *from, *replayed))
            }
            _ => None,
        })
        .collect();
    assert!(old.len() >= 3, "{old:?}");
    for (n, from, replayed) in &old {
        let windows = outcome.record.next[*n] - first;
        assert!(
            *replayed < from - first + 4 && *replayed < windows,
            "n{n} replayed {replayed} windows of {windows}"
        );
    }
}

// REQ: OA-NOD-025
#[test]
fn a_plan_is_admissible_unless_more_than_half_of_the_list_can_compute_wrong() {
    // Derivation: the one thing a plan may not do is have more than half of a list make the same
    // wrong result, for those would be the majority (a rule that counts claims cannot tell them
    // from the right ones). Of three members, two wrong are more than half and are left out, and
    // one is fine; of four, two wrong are half and are allowed (nobody is named). A member that is
    // dead or cut off stays on the list and counts, so it changes nothing. A member leaves the
    // list when the authority takes it off (a crash or a flipped bit damaged its log) and is out
    // of the count of a window it is void for (it lies): of four with two wrong, one of those
    // leaves three with two wrong; of five, one leaves four, of which two are half and allowed,
    // and two leave three. A node that computes wrong is not counted as off the list.
    let plan = |members: usize, faults: Vec<Fault>| written(1, members, faults);
    assert!(plan(3, compute(&[0])).admissible());
    assert!(!plan(3, compute(&[0, 1])).admissible());
    assert!(plan(4, compute(&[0, 1])).admissible());
    assert!(plan(5, compute(&[0, 1])).admissible());
    let with = |mut faults: Vec<Fault>, more: Vec<Fault>| {
        faults.extend(more);
        faults
    };
    let stop = vec![crash(0, 30_044, 7_976, 650, true)];
    assert!(!plan(4, with(compute(&[1, 2]), stop.clone())).admissible());
    // Silent members stay on the list: cut from every other member, or on the smaller side.
    assert!(plan(
        4,
        with(compute(&[2, 3]), cut(0, &[1, 2, 3], 12_425, 81_418))
    )
    .admissible());
    let side = Fault::Partition {
        side: 0b0001,
        from: 10_000,
        to: 40_000,
    };
    assert!(plan(4, with(compute(&[2, 3]), vec![side])).admissible());
    let stopped = crash(2, 30_044, 7_976, 650, true);
    assert!(plan(5, with(compute(&[0, 1]), vec![stopped])).admissible());
    let two_off = vec![stopped, crash(3, 50_000, 7_976, 650, true)];
    assert!(!plan(5, with(compute(&[0, 1]), two_off)).admissible());
    // A member that lies can be void for a window: with a crash beside it, two are off the list.
    let flood = Fault::Flood {
        node: 4,
        from: 10_000,
        to: WHOLE_RUN,
    };
    assert!(plan(5, with(compute(&[0, 1]), vec![flood])).admissible());
    assert!(!plan(5, with(compute(&[0, 1]), vec![flood, stopped])).admissible());
    // One wrong of four with one off is fine (1 of 3), and so is a crash of one that is wrong.
    assert!(plan(4, with(compute(&[1]), stop)).admissible());
    assert!(plan(
        4,
        with(compute(&[0, 1]), vec![crash(0, 30_044, 7_976, 650, true)])
    )
    .admissible());
}

// ---- plans of seeds that failed, written out ----

// REQ: OA-NOD-025
#[test]
fn a_list_in_which_more_than_half_compute_wrong_names_an_honest_node_and_no_plan_makes_one() {
    // Derivation: four members; n1 and n2 compute wrong (the same result). n0 is cut off from
    // 13.9 s to 74.6 s and stops at 30.0 s for 8.0 s; the crash damages its log, and the authority
    // takes it off the list from window 1 on. Three members are left, two of them hold one claim,
    // and n3, which computed right, is named. That is the rule (more than half of the list), and
    // it is wrong only because more than half of the list computes wrong: the plan is not
    // admissible. The cut-off alone takes nobody off the list: without the crash the list stays
    // at four, two against one is not more than half of it, and nobody is named.
    let mut faults = compute(&[1, 2]);
    faults.push(crash(0, 30_044, 7_976, 650, true));
    faults.extend(cut(0, &[1, 2, 3], 13_883, 74_596));
    let plan = written(4017112, 4, faults);
    assert!(!plan.admissible());
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(
        named_by(&outcome, 2).contains(&3),
        "{:?}",
        named_by(&outcome, 2)
    );
    assert!(outcome.failures.iter().any(|f| f.check == 'a'));

    let mut faults = compute(&[1, 2]);
    faults.extend(cut(0, &[1, 2, 3], 13_883, 74_596));
    let plan = written(4017112, 4, faults);
    assert!(plan.admissible());
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    for node in 0..4 {
        assert!(named_by(&outcome, node).is_empty(), "n{node} named");
    }
}

/// Losses of every link of `node` to each of `others` (both directions) from `from` to `to`.
fn cut(node: usize, others: &[usize], from: u64, to: u64) -> Vec<Fault> {
    others
        .iter()
        .map(|o| Fault::Loss {
            scope: Scope::Pair(node, *o),
            from,
            to,
            permille: 1_000,
            salt: 7 + *o as u64,
        })
        .collect()
}

fn compute(nodes: &[usize]) -> Vec<Fault> {
    nodes
        .iter()
        .map(|n| Fault::Compute { node: *n, from: 0 })
        .collect()
}

fn written(seed: u64, members: usize, faults: Vec<Fault>) -> Plan {
    Plan {
        seed,
        members,
        faults,
    }
}

/// The members that `node` named for a compute fault in a comparison window.
fn named_by(outcome: &oa_node_check::sim::run::Outcome, node: usize) -> Vec<usize> {
    let mut named: Vec<usize> = outcome
        .record
        .notices
        .iter()
        .filter_map(|(_, n, notice)| match notice {
            Notice::Compute {
                member,
                lane: LaneKind::Compare,
                ..
            } if *n == node => Some(*member),
            _ => None,
        })
        .collect();
    named.sort_unstable();
    named.dedup();
    named
}

fn plan_128() -> Plan {
    let mut faults = compute(&[4, 0]);
    faults.extend(cut(1, &[4], 38_417, 97_762));
    written(128, 5, faults)
}

fn plan_2150() -> Plan {
    let mut faults = compute(&[0, 4]);
    faults.extend(cut(3, &[4], 16_044, 66_761));
    written(2150, 5, faults)
}

fn plan_1309() -> Plan {
    let mut faults = compute(&[4, 0]);
    faults.extend(cut(1, &[0, 2, 3, 4], 22_793, 64_742));
    written(1309, 5, faults)
}

/// Two wrong members of five, and one honest node cut from the two others for 60 s.
fn plan_3195() -> Plan {
    let mut faults = compute(&[2, 1]);
    faults.extend(cut(0, &[3, 4], 12_425, 81_418));
    written(3195, 5, faults)
}

fn plan_4016() -> Plan {
    let mut faults = compute(&[1, 0]);
    faults.extend(cut(2, &[0, 1], 32_512, 95_447));
    faults.push(Fault::Partition {
        side: 0b00100,
        from: 74_464,
        to: 88_137,
    });
    written(4016, 5, faults)
}

/// Two of four compute wrong, n3 cut from n1 for 69 s, and n1 down for 6 s.
fn plan_10502() -> Plan {
    let mut faults = vec![Fault::Crash {
        node: 1,
        at: 66_881,
        down_ms: 6_012,
        keep_permille: 622,
        torn: false,
        flip: Flip::None,
        salt: 3,
    }];
    faults.extend(compute(&[2, 1]));
    faults.extend(cut(3, &[1], 35_801, 104_777));
    written(10502, 4, faults)
}

/// Two of four compute wrong, n3 cut from n0 for 46 s, and n0 down for 18 s.
fn plan_11216() -> Plan {
    let mut faults = vec![Fault::Crash {
        node: 0,
        at: 81_130,
        down_ms: 17_867,
        keep_permille: 551,
        torn: false,
        flip: Flip::None,
        salt: 3,
    }];
    faults.extend(compute(&[0, 2]));
    faults.extend(cut(3, &[0], 30_067, 76_481));
    written(11216, 4, faults)
}

/// n4 and n0 compute wrong, n1 drips summaries and gives two of them, n3 cut from n0, n2 and n4.
fn plan_12284() -> Plan {
    let mut faults = compute(&[4, 0]);
    faults.push(Fault::DripSummaries {
        node: 1,
        from: 8_830,
        to: 118_303,
    });
    faults.extend(cut(3, &[0, 2, 4], 38_482, 111_197));
    faults.push(Fault::TwoSummaries {
        node: 1,
        from: 19_844,
        to: 121_197,
    });
    written(12284, 5, faults)
}

fn plan_2996() -> Plan {
    let mut faults = vec![
        Fault::Partition {
            side: 0b01001,
            from: 33_120,
            to: 58_655,
        },
        Fault::MemoryFlip {
            node: 2,
            at: 49_212,
            target: Target::State,
            pick: 1,
        },
        Fault::Flood {
            node: 1,
            from: 10_624,
            to: WHOLE_RUN,
        },
    ];
    faults.extend(cut(3, &[0, 2, 4], 19_636, 73_374));
    faults.extend(cut(3, &[0, 1, 2, 4], 28_799, 77_596));
    written(2996, 5, faults)
}

fn plan_5969() -> Plan {
    let mut faults = vec![
        Fault::Compute {
            node: 1,
            from: 44_963,
        },
        Fault::MemoryFlip {
            node: 4,
            at: 91_221,
            target: Target::Report,
            pick: 1,
        },
        Fault::Loss {
            scope: Scope::All,
            from: 66_352,
            to: 92_501,
            permille: 260,
            salt: 4,
        },
        Fault::Crash {
            node: 0,
            at: 34_404,
            down_ms: 11_781,
            keep_permille: 323,
            torn: true,
            flip: Flip::None,
            salt: 5,
        },
        Fault::Flood {
            node: 2,
            from: 8_794,
            to: 42_247,
        },
    ];
    faults.extend(cut(4, &[0, 1, 2, 3], 27_274, 89_329));
    written(5969, 5, faults)
}

fn crash(node: usize, at: u64, down_ms: u64, keep_permille: u16, torn: bool) -> Fault {
    Fault::Crash {
        node,
        at,
        down_ms,
        keep_permille,
        torn,
        flip: Flip::None,
        salt: 3,
    }
}

fn flip_state(node: usize, at: u64) -> Fault {
    Fault::MemoryFlip {
        node,
        at,
        target: Target::State,
        pick: 1,
    }
}

/// A state flip, then a crash of the same node, with a third node cut off from two others.
fn plan_7940() -> Plan {
    let mut faults = vec![
        flip_state(2, 42_862),
        crash(2, 53_938, 5_563, 935, false),
        Fault::TwoSummaries {
            node: 0,
            from: 30_652,
            to: WHOLE_RUN,
        },
    ];
    faults.extend(cut(1, &[2, 3, 4], 35_715, 105_211));
    written(7940, 5, faults)
}

fn plan_8631() -> Plan {
    let mut faults = vec![
        flip_state(4, 58_972),
        Fault::Flood {
            node: 1,
            from: 28_685,
            to: WHOLE_RUN,
        },
    ];
    faults.extend(cut(3, &[0, 1, 2, 4], 37_622, 80_770));
    written(8631, 5, faults)
}

fn plan_11296() -> Plan {
    written(
        11296,
        3,
        vec![
            Fault::Partition {
                side: 0b110,
                from: 74_313,
                to: 113_793,
            },
            flip_state(2, 64_017),
            crash(0, 65_159, 18_605, 654, true),
        ],
    )
}

fn plan_12348() -> Plan {
    let mut faults = vec![
        crash(1, 59_567, 6_783, 221, false),
        flip_state(1, 46_952),
        Fault::TwoSummaries {
            node: 0,
            from: 24_093,
            to: 116_827,
        },
    ];
    faults.extend(cut(3, &[2, 4], 32_409, 106_827));
    faults.extend(cut(3, &[1], 31_214, 95_938));
    written(12348, 5, faults)
}

fn plan_12514() -> Plan {
    written(
        12514,
        4,
        vec![
            Fault::Partition {
                side: 0b1010,
                from: 85_383,
                to: 120_000,
            },
            Fault::SlowDisk {
                node: 0,
                from: 70_864,
                to: 104_659,
                latency_ms: 943,
            },
            Fault::Flood {
                node: 0,
                from: 11_554,
                to: WHOLE_RUN,
            },
        ],
    )
}

// REQ: OA-NOD-020
#[test]
fn check_m_leaves_out_a_window_whose_difference_waits_for_a_log_read_that_a_loss_made_empty() {
    // Derivation: three members; n0 floods from 10.6 s and gives n1 and n2 different summaries of
    // the windows it releases early; the link between n1 and n2 loses 479 of 1000 messages from
    // 42.6 s to 69.0 s, so some of what each relays to the other is lost, and the log reads of n2
    // and n1 at 65 s and 67 s find the rest incomplete. The next read of the same log waits 80
    // ticks (OA-NOD-023), so the two summaries meet at 145 s and the nodes hold one set at 149 s,
    // for a window ready at 130 s that check (m) held to 147 s. The nodes did what the design
    // says (a read for nothing is not repeated at once); the check held the window to a bound
    // that a read made inside the loss does not keep.
    let plan = written(
        2012906,
        3,
        vec![
            Fault::Loss {
                scope: Scope::Pair(1, 2),
                from: 42_610,
                to: 68_950,
                permille: 479,
                salt: 5,
            },
            Fault::FeedLoss {
                node: 1,
                from: 19_853,
                to: 55_366,
                permille: 417,
                salt: 6,
            },
            Fault::Flood {
                node: 0,
                from: 10_576,
                to: WHOLE_RUN,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-022
#[test]
fn a_member_that_lists_reports_it_never_serves_does_not_hold_back_the_revision_of_older_windows() {
    // Derivation: four members; n3 gives partial reports all the run (its summary of each window
    // lists reports it does not serve), n2 is cut off from the rest from 83.9 s to 100.8 s and n0
    // stops at 96.7 s for 17.7 s. The summaries of n2 for windows 15 and 16 reach n1, and those of
    // n0 and n1 reach n2, at 101 s. Each of them held a window without the other, and with n3's
    // summary of every later window late again and again, the node that waited `ABSENT_NS` for
    // the oldest window found the one after it still waiting, and a revision that goes to the
    // latest window never began: the two ended with one member-window apart in every window, for
    // the 150 s that were left. The wait is counted from the oldest late window: n1 revises at 105 s,
    // n2 at 111 s, and the sets are the same in the end.
    let plan = written(
        3013478,
        4,
        vec![
            Fault::Crash {
                node: 0,
                at: 96_718,
                down_ms: 17_738,
                keep_permille: 980,
                torn: true,
                flip: Flip::Log,
                salt: 7_663_911_757_981_464_519,
            },
            Fault::Partition {
                side: 0b100,
                from: 83_858,
                to: 100_837,
            },
            Fault::PartialReports {
                node: 3,
                from: 3_708,
                to: WHOLE_RUN,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let revised = |node: usize| {
        outcome
            .record
            .notices
            .iter()
            .filter(|(t, n, notice)| {
                *n == node
                    && *t < 125_000
                    && matches!(
                        notice,
                        Notice::Revised {
                            from: 358_938_015,
                            ..
                        }
                    )
            })
            .count()
    };
    assert!(
        revised(1) >= 1 && revised(2) >= 1,
        "{} {}",
        revised(1),
        revised(2)
    );
}

// REQ: OA-NOD-023
#[test]
fn a_node_whose_log_read_in_a_cut_off_waits_for_the_next_is_not_held_to_the_end_of_the_run() {
    // Derivation: (1) four members; n3 is cut off from 78.0 s to 115.8 s and lies about its cover
    // (13.3 s to 87.8 s), and n1 stops at 80.0 s for 11.0 s with 127 of 1000 unsynced writes
    // kept. n1 reads its log at 92.1 s, in the cut-off; the next read of the log
    // waits (OA-NOD-023, 140 s here), so it comes at 232.1 s and
    // its revision of 43 windows, at the 2 windows a tick of the toy, runs past the end of the
    // run at 250 s. n0's reads are at 121.0 s and 201.0 s. The two end one member-window apart for
    // every window, which check (i) did not wait for. (2) Three members; n0 and n1 are cut off
    // from n2 from 72.5 s to 110.4 s and again from 106.3 s to 120.0 s, n0 alone from 20.7 s to
    // 59.2 s, and n2 stops at 55.1 s for 15.9 s and restarts at 71.0 s with 615 of 1000 unsynced
    // writes kept. Its read of the log at 73.1 s is in the cut-off; the next read is 140 s
    // later (213.1 s) and the 43 windows it revises are replayed at 222 s, when too little of the
    // run is left for 12 matches in a row: check (f) held it to be trusted by the end.
    let one = written(
        5005640,
        4,
        vec![
            Fault::Crash {
                node: 1,
                at: 80_029,
                down_ms: 11_032,
                keep_permille: 127,
                torn: true,
                flip: Flip::None,
                salt: 2_784_603_260_934_186_276,
            },
            Fault::Partition {
                side: 8,
                from: 77_987,
                to: 115_753,
            },
            Fault::InflatedCover {
                node: 3,
                from: 13_299,
                to: 87_832,
            },
        ],
    );
    let two = written(
        5024246,
        3,
        vec![
            Fault::Partition {
                side: 3,
                from: 106_255,
                to: 120_000,
            },
            Fault::Partition {
                side: 3,
                from: 72_472,
                to: 110_353,
            },
            Fault::Partition {
                side: 1,
                from: 20_730,
                to: 59_189,
            },
            Fault::Crash {
                node: 2,
                at: 55_126,
                down_ms: 15_916,
                keep_permille: 615,
                torn: false,
                flip: Flip::None,
                salt: 8_096_453_362_547_061_500,
            },
        ],
    );
    for plan in [one, two] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{}: {:?}",
            plan.seed,
            outcome.failures
        );
    }
}

// REQ: OA-NOD-029
#[test]
fn a_node_whose_copy_of_a_report_a_flipped_bit_spoiled_takes_the_one_its_log_holds_when_it_reads_it(
) {
    // Derivation: three members; n2 has a bit flip in a report it holds (88.7 s), a window of
    // its own that n0 (stopped at 60.2 s for 18.1 s, restarted at 78.3 s) holds the summary of and
    // lacks the 5 reports of. n2 answered every request of n0 with the spoiled copies, which n0
    // refuses (they do not hash to their leaves), for the rest of the run, and its read of the log at
    // 126 s kept the copies in memory (`or_insert`) over the intact ones it had read. The two ended
    // one member-window apart in every window, which is check (i). The read replaces a spoiled
    // copy by the one of the log: n0 gets the reports at once and revises.
    let plan = written(
        5007765,
        3,
        vec![
            Fault::Clock {
                node: 2,
                skew_ms: 1_037,
                drift_ppm: -259,
            },
            Fault::Crash {
                node: 1,
                at: 70_220,
                down_ms: 12_650,
                keep_permille: 254,
                torn: false,
                flip: Flip::Marks,
                salt: 365_308_562_481_381_709,
            },
            Fault::Loss {
                scope: Scope::Node(0),
                from: 79_993,
                to: 118_729,
                permille: 180,
                salt: 13_589_207_143_365_054_379,
            },
            Fault::Crash {
                node: 0,
                at: 60_186,
                down_ms: 18_113,
                keep_permille: 994,
                torn: true,
                flip: Flip::None,
                salt: 14_609_294_798_204_124_448,
            },
            Fault::MemoryFlip {
                node: 2,
                at: 88_734,
                target: Target::Report,
                pick: 8_772_857_623_402_840_065,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

// REQ: OA-NOD-023, OA-NOD-032, OA-NOD-037
#[test]
fn proofs_of_old_windows_that_come_in_any_order_are_taken_in_within_the_bounds() {
    // Derivation: three plans of a sweep in which a member signs two summaries, and the proofs of
    // windows older than memory reach the others out of order. In 24016791 two nodes were given
    // the proof of a window whose block their session had let go, and did nothing about it, nor
    // searched for another difference, for 57 s (check (n)). In 24007051 and 24008966 the proof
    // that came first began a long replay and one for an older window, milliseconds after it,
    // waited for all of it and then for a second one (check (m)). What each needs has a test of
    // its own in `tests/machine.rs`. Two more came from the sweep of the code with those fixes:
    // in 25010329 a replay begun again adopted, in the tick it began again, windows beyond the
    // replay rate (check (k)); in 25016934 a summary for the oldest window in memory that waited
    // for its reports through a partition got them just as the window left memory, and was lost
    // until a read of the log found it again (check (m)). One more from the sweep after those: in
    // 25033074 a bit flip broke reports of node 0's own window 6, which it asked nobody for, so a
    // replay waited at the window for 100 s, until it left memory (check (i)). Three more from the
    // sweep of 26,000,000 on: in 26016183 a member that wanted only a window memory still held (a
    // late one) was made to wait as if a read for it brought nothing, and the next read came after
    // the end (check (i)); in 26009631 check (o) blamed the replay for the wait for the reports of
    // a member that lists reports it does not serve, which a node makes with or without a replay;
    // in 26006951 check (b) did not count the claim of a node that named at its adoption and
    // revised the window 17 ms later, before the claim was sent (as on main). And from the
    // after-land run of the branch: in 18506037 check (b) counted the claim of a member the nodes
    // had proved void as a holder of a split (as on main).
    for seed in [
        24_016_791, 24_007_051, 24_008_966, 25_010_329, 25_016_934, 25_033_074, 26_016_183,
        26_009_631, 26_006_951, 18_506_037,
    ] {
        let outcome = run_plan(&Plan::generate(seed), Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{seed}: {:?}",
            outcome.failures
        );
    }
}

// REQ: OA-NOD-032
#[test]
fn a_search_whose_answers_a_bad_link_lost_is_made_again_when_the_link_is_good() {
    // Derivation: the plan of seed 18006091 less the two faults it does not need. n2 of three
    // gives n0 and n1 different summaries of window 11 and both adopt it; from 66.3 s to 99.3 s
    // every link drops about half of what it carries, so the two summaries do not cross, and a
    // search between n0 and n1 in that time gets no answer. The nodes used to hold that against
    // each other and, with the peer to search with picked by the tick, kept their records apart
    // until 163 s (check (m)). The run fails only with both of those put back; each has a test
    // of its own in `tests/machine.rs`. Here n2 is void for the window at both within 20 s of the
    // end of the loss: two windows, and a search that may have begun a moment before and runs
    // its 10 s.
    let seed = 18_006_091;
    let plan = Plan::generate(seed).without(&[1, 4]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let window = 358_938_011;
    for node in [0, 1] {
        assert!(
            outcome.record.notices.iter().any(|(at, n, notice)| {
                *n == node && *at <= 119_341 && *notice == Notice::Voided { member: 2, window }
            }),
            "n{node}"
        );
    }
}

// REQ: OA-NOD-023
#[test]
fn a_proof_that_one_node_took_before_any_summary_reaches_the_node_that_holds_a_summary() {
    // Derivation: the plan of seed 21001316 less the faults it does not need. n3 of four signs two
    // summaries of window 15. n2 takes the proof at 87 s and never holds a summary of n3 for it;
    // no copy of the proof reaches n1, which holds one of the summaries. n1 asks n2 about
    // the window at every tick and after every read of its log. An answer that names a proof
    // only beside a summary of the member never has it, and the two held different members for the
    // window to the end of the run (check (i)).
    let seed = 21_001_316;
    let plan = Plan::generate(seed).without(&[1, 2, 3]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    // Since the revisions go on in a second lane the proof for window 15 no longer meets one
    // summary of it at n1 (neither node takes it), so the last window both void is 14; the
    // answer that carries a proof without a summary is held by a test of its own in
    // `tests/machine.rs`.
    let window = 358_938_014;
    for node in [1, 2] {
        assert!(
            outcome.record.notices.iter().any(|(_, n, notice)| {
                *n == node && *notice == Notice::Voided { member: 3, window }
            }),
            "n{node}"
        );
    }
}

// REQ: OA-NOD-023
#[test]
fn a_node_that_computes_a_window_again_with_another_result_does_not_contradict_itself() {
    // Derivation: the plan of seed 21016754 less the faults it does not need. A bit flips in the
    // memory of n1's engine at 66.8 s, and the checkpoints it publishes after are wrong. At 93 s
    // a change in window 13 that needs its log has it go back to the start of the lane, so it
    // adopts windows 10 to 12 again, with the sets they had, on an engine that is right. They
    // come out another way than it published. If it published them it would have said two things
    // of one set, which is what a liar does, and its peers would say so (checks (a) and (d)).
    // It leaves what it said of them standing and compares them no more; from window 13 on
    // its checkpoints have larger sets and are new.
    let seed = 21_016_754;
    let plan = Plan::generate(seed).without(&[0, 2, 4, 5, 6, 7, 10]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    // The premise has moved: a revision that changes the members of the windows and none of their
    // sets does not go back at all (it was a replay of the whole lane when it came from the log),
    // so n1 takes the members of windows 4 to 14 at 93 s with no window adopted again, and
    // there is no replay of windows past the flip to come out another way. The replay
    // that does is held by `a_replay_that_comes_out_another_way_is_not_a_second_claim` in
    // `tests/machine.rs`.
    let revised = outcome.record.notices.iter().any(|(at, n, notice)| {
        *n == 1
            && *at > 66_835
            && matches!(notice, Notice::Revised { from, to, replayed: 0 } if *to - *from >= 9)
    });
    assert!(
        revised,
        "the plan no longer has n1 take the members of the old windows"
    );
}

// REQ: OA-NOD-032
#[test]
fn a_proof_that_comes_late_for_a_window_already_gone_back_over_does_not_put_a_search_off() {
    // Derivation: five members; n2 floods, with two summaries of some windows, and every message
    // takes 2.4 s more from 87.5 s to 104.1 s. The proof against n2 for window 0, which the nodes
    // went back over at 14 s, comes again at 102.9 s, when it has left their memory. They owed
    // the window a second revision with nothing to change in it, and a node that owes one begins
    // no search. n0 and n4 hold one summary of n2 for window 20 and n1 and n3 the other (the
    // delay kept them from crossing in time), so the records stayed apart to the end of the run
    // (checks (i) and (n)). A copy of a proof already applied asks for nothing: the search finds
    // the two summaries and n2 is void for window 20 at every healthy node.
    let plan = written(
        7014349,
        5,
        vec![
            Fault::Delay {
                scope: Scope::All,
                from: 87_469,
                to: 104_121,
                add_ms: 2_409,
                jitter_ms: 95,
                salt: 15_570_031_798_820_209_996,
            },
            Fault::Flood {
                node: 2,
                from: 7_193,
                to: 61_671,
            },
            Fault::InflatedCover {
                node: 2,
                from: 20_692,
                to: WHOLE_RUN,
            },
        ],
    );
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let window = 358_938_020;
    for node in [0, 1, 3, 4] {
        assert!(
            outcome.record.notices.iter().any(|(_, n, notice)| {
                *n == node && *notice == Notice::Voided { member: 2, window }
            }),
            "n{node}"
        );
    }
}

// REQ: OA-NOD-020, OA-NOD-046
#[test]
fn check_e_asks_for_an_exposure_only_of_nodes_that_met_while_they_held_the_two_claims() {
    // Derivation: four members; n1 gives n0 and n3 different checkpoints from 39.7 s to 57.4 s,
    // n2 is off the list (its marks are damaged at 18.0 s), and the link of n0 and n3 loses
    // everything from 34.6 s to 94.3 s. The nodes keep 6 windows (30 s), so the claims of the last
    // window n1 lied about have left memory by 85 s, 9 s before the two can talk: nobody can expose
    // it, and the run says so in `never_met`. With the link whole from 60 s the two meet with the
    // claims of the later windows in memory (from 60 s to 85 s is more than the 10 s of
    // `TALK_MS`) and n1 is exposed. A planted machine that does not pass claims on is still
    // failed by the check in that second run. In the first run (the link of n0 and n3 whole at
    // 94.3 s) the two hold the claims in their logs and not in memory, and the audit by block
    // digests (OA-NOD-040) finds them: when the link heals they have not heard each other for
    // longer than their memory, ask for the digests of the blocks they did not compare, find the
    // block of the window apart, read the claims of it from their logs and a healthy node says n1
    // equivocated, within `audit_bound_ms` of the heal (check (q)). Without the audit
    // (`Bug::NoAudit`) nobody says it and check (q) fails; L11 is narrowed to what the audit
    // cannot cover, in `docs/requirements/node-network.md`.
    let plan = |heals: u64| {
        written(
            7000302,
            4,
            vec![
                Fault::Crash {
                    node: 2,
                    at: 18_049,
                    down_ms: 18_784,
                    keep_permille: 176,
                    torn: false,
                    flip: Flip::Marks,
                    salt: 14_977_993_701_131_469_024,
                },
                Fault::Equivocate {
                    node: 1,
                    from: 39_744,
                    to: 57_376,
                },
                Fault::Loss {
                    scope: Scope::Pair(0, 3),
                    from: 34_565,
                    to: heals,
                    permille: 1_000,
                    salt: 13_601_581_078_413_612_317,
                },
            ],
        )
    };
    let apart = run_plan(&plan(94_291), Bugs::none()).unwrap();
    assert!(apart.failures.is_empty(), "{:?}", apart.failures);
    assert_eq!((apart.stats.exposed, apart.stats.never_met), (1, 0));
    assert_eq!(apart.stats.audited, 1);
    let said = apart
        .record
        .notices
        .iter()
        .filter(|(_, n, notice)| {
            *n != 1 && matches!(notice, Notice::Equivocation { member: 1, .. })
        })
        .map(|(t, _, _)| *t)
        .min()
        .unwrap();
    let healed = 94_291;
    assert!(
        said > healed,
        "said at {said} ms, before the link was whole"
    );
    assert!(
        said - healed <= audit_bound_ms(6, 12),
        "said {} ms after the heal",
        said - healed
    );
    let unaudited = run_plan(&plan(94_291), Bugs::none().with(Bug::NoAudit)).unwrap();
    assert_eq!((unaudited.stats.exposed, unaudited.stats.never_met), (0, 1));
    assert!(
        unaudited.failures.iter().any(|f| f.check == 'q'),
        "{:?}",
        unaudited.failures
    );
    let met = run_plan(&plan(60_000), Bugs::none()).unwrap();
    assert!(met.failures.is_empty(), "{:?}", met.failures);
    assert_eq!((met.stats.exposed, met.stats.never_met), (1, 0));
    let silent = run_plan(&plan(60_000), Bugs::none().with(Bug::NoRelay)).unwrap();
    assert!(
        silent.failures.iter().any(|f| f.check == 'e'),
        "{:?}",
        silent.failures
    );
}

/// Four members of which member 3 gives two summaries of every window until the cut-off ends,
/// and node 1 is cut off from nodes 0 and 2 from 20 s to 3,700 s (736 windows of 5 s) with the
/// nodes keeping 64 windows, in a run of `run_ms`.
fn long_cut_off_plan(run_ms: u64) -> Plan {
    let (from, to) = (20_000, 3_700_000);
    let mut plan = cut_off_plan(Some(64), from, to, run_ms);
    for fault in &mut plan.faults {
        if let Fault::TwoSummaries { to: end, .. } = fault {
            *end = to;
        }
    }
    plan
}

/// The same, with member 3 giving two summaries of every window to the end of the run, the cut-off
/// and after it.
fn long_cut_off_whole_run_plan(run_ms: u64) -> Plan {
    let mut plan = long_cut_off_plan(run_ms);
    for fault in &mut plan.faults {
        if let Fault::TwoSummaries { to: end, .. } = fault {
            *end = WHOLE_RUN;
        }
    }
    plan
}

/// Runs the long cut-off, prints what it cost and returns what the checks need.
fn run_long_cut_off(run_ms: u64) -> oa_node_check::sim::run::Outcome {
    run_long_plan(&long_cut_off_plan(run_ms))
}

/// Runs a plan of the long cut-off, prints what it cost and returns what the checks need.
fn run_long_plan(plan: &Plan) -> oa_node_check::sim::run::Outcome {
    let outcome = run_plan(plan, Bugs::none()).unwrap();
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    let windows = outcome.record.next.iter().map(|n| n - first).min().unwrap();
    let longest = outcome
        .record
        .notices
        .iter()
        .filter_map(|(_, _, n)| match n {
            Notice::Revised { replayed, .. } => Some(*replayed),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let replays: Vec<usize> = (0..4)
        .map(|node| {
            outcome
                .record
                .notices
                .iter()
                .filter(|(_, n, notice)| {
                    *n == node
                        && matches!(notice, Notice::Revised { replayed, .. } if *replayed > 0)
                })
                .count()
        })
        .collect();
    eprintln!(
        "long run: replays of each node {replays:?}; audits of each node {:?}; digest bytes of each node {:?}; {windows} windows, cut off 736; longest replay {longest} windows ({} ticks at 2 a tick); \
         most of the log held at once (session, replay, records) {:?}; bytes of the log read {:?}; log {:?}",
        outcome.record.audit.iter().map(|a| (a.audits, a.sent, a.received)).collect::<Vec<_>>(),
        outcome.record.digest_bytes,
        longest.div_ceil(2),
        outcome.record.log_held,
        outcome.record.log_read,
        outcome.record.disks.iter().map(|d| d.0.len()).collect::<Vec<_>>(),
    );
    outcome
}

// REQ: OA-NOD-037
#[test]
fn a_replay_that_never_ended_is_held_to_a_record_for_each_window_it_adopted_again() {
    // Derivation: in each of these seeds (from the first sweep after the step, 24,000,000 on) a node
    // is cut off, heals and goes back over windows older than its memory, and the run ends, or the
    // node crashes, before the replay is exchanged: the node held the records of 3 to 6 windows
    // that the log never got, so no `Revised` said how many windows it had replayed, and the
    // log has no frame as large as the largest of them. Check (p) counted the pending records
    // against the windows of the revisions that ended and the largest frame of the final log, and
    // failed these. It counts them against the windows the replay had adopted again and the
    // largest record it held, and the world checks that a replay holds no more records than
    // windows.
    for seed in [
        24_001_043, 24_003_195, 24_004_661, 24_004_848, 24_014_701, 24_022_588,
    ] {
        let outcome = run_seed(seed, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "seed {seed}: {:?}",
            outcome.failures
        );
    }
}

// REQ: OA-NOD-039
#[test]
fn a_cut_off_of_736_windows_heals_in_slices_from_blocks_of_the_log_and_ends_with_one_record() {
    // Derivation: node 1 is cut off from nodes 0 and 2 for 736 windows (3,680 s) while member 3
    // gives it one summary of each window with a report more than it gives the others; the nodes
    // keep 64 windows and the run goes on for 5,000 s (1,000 windows; the toy's lane takes about
    // 4,000, an `#[ignore]`d run below does that). When the cut-off heals each side holds one
    // of two summaries of 736 windows older than its memory: they read their logs by the blocks
    // of 64 windows the claims and the search want (at most 4 for a session), node 1 replays
    // the lane of 800 windows in slices of 2 a tick, which is 400 ticks, and every check passes,
    // check (n) among them (the two sides end with one record in each window, within its bound),
    // and (p): no node held more of its log at once than the blocks allow, though the log is
    // 2.8 MB and a session holds under 0.6 MB.
    let outcome = run_long_cut_off(5_000_000);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    assert!(outcome.record.next.iter().all(|n| n - first >= 990));
    // Node 1 went back over the whole lane in one revision of more than 700 windows.
    let longest = outcome
        .record
        .notices
        .iter()
        .filter_map(|(_, n, notice)| match notice {
            Notice::Revised { replayed, .. } if *n == 1 => Some(*replayed),
            _ => None,
        })
        .max()
        .unwrap();
    assert!(longest >= 700, "{longest}");
    // One record at the end: the last checkpoints of the three nodes that do not lie are the same.
    let last = *outcome.record.next.iter().min().unwrap() - 8;
    let ends: Vec<_> = (0..3)
        .map(|n| {
            outcome
                .record
                .published
                .get(&(n, LaneKind::Compare, last))
                .and_then(|v| v.iter().max_by_key(|p| (p.cover.weight(), p.time)))
                .map(|p| {
                    let mut body = p.body.clone();
                    body.origin = String::new();
                    (body, p.cover.clone())
                })
        })
        .collect();
    assert!(ends.iter().all(|e| e.is_some() && *e == ends[0]));
    // What was held at once is a fraction of the log, and what was read is some times the log.
    for (n, (session, replay, records)) in outcome.record.log_held.iter().enumerate() {
        let log = outcome.record.disks[n].0.len();
        assert!(
            session + replay + records < log / 2,
            "n{n}: {session} {replay} {records} of {log}"
        );
    }
}

// REQ: OA-NOD-047
#[test]
fn a_cut_off_of_736_windows_with_a_member_that_keeps_giving_two_summaries_ends_with_one_record() {
    // Derivation: the same run as the one above, with member 3 giving two summaries of every
    // window to the end of the run and not only to the heal (`to: WHOLE_RUN`). The windows
    // older than the memory of the two sides are not compared by anyone when the link heals, and
    // the windows after the heal keep adding proofs against member 3 at the nodes that hold them:
    // before the audit check (n) failed at 5,000 s (the nodes took in the proofs of the old
    // windows one session after another, each with a replay of its own, and the new ones came as
    // fast); the audit asks every block of the gap for its digests, hands all the windows that
    // differ to the search, and the one replay takes all the proofs. Every check passes.
    let outcome = run_long_plan(&long_cut_off_whole_run_plan(5_000_000));
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    assert!(outcome.record.next.iter().all(|n| n - first >= 990));
    // The node that was cut off audited each of the other two once at least, and the others it.
    for node in 0..3 {
        assert!(outcome.record.audit[node].audits > 0, "n{node}");
    }
    // Block digests of a node: two 32-byte hashes for each block of 64 windows that left memory.
    let blocks = (outcome.record.next.iter().map(|n| n - first).min().unwrap() - 64) / 64;
    assert!(outcome
        .record
        .digest_bytes
        .iter()
        .all(|b| *b as u64 <= 64 * (blocks + 1)));
}

// REQ: OA-NOD-039
#[test]
#[ignore = "the toy's whole capacity: 4,000 windows, minutes"]
fn the_same_cut_off_in_a_run_of_the_toys_whole_capacity_ends_with_one_record() {
    // Derivation: the toy's lane tree holds 32,768 leaves and a window of the run adds about 8,
    // so it takes about 4,000 windows (20,000 s). The same cut-off, then 16,000 s more.
    let outcome = run_long_cut_off(20_000_000);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario { seed: 21, crowd: 0 }.first_window();
    assert!(outcome.record.next.iter().all(|n| n - first >= 3_900));
}
