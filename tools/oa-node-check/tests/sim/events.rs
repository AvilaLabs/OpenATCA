//! Plans of seeds that once found a fault, each with what took place in it: a change of what the nodes
//! send can take the event out of the plan, and the test then says so and not that all is well.

use super::*;

/// The planted bugs no seed is known to find by itself. `no-audit` is found by check (q)
/// in the written plan of two nodes cut off from each other beside a member that equivocates;
/// `budget-stays-empty` by a test of the machine and, beside the other, by check (m) (the test of a
/// member refused for good); `one-summary-bucket` by check (m) in the written plan of a node back
/// from a cut-off; and `no-kept` by check (m) in the plan A of OA-NOD-059, below.
pub(super) const WITHOUT_SEED: [&str; 4] = [
    "no-audit",
    "budget-stays-empty",
    "one-summary-bucket",
    "no-kept",
];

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

/// Whether a crash of the node took a summary of its own that nobody was given, and the node signed
/// another one of the window after.
fn froze_another_after_a_crash(record: &Record, node: usize) -> bool {
    record.dropped.iter().any(|d| {
        let Some((window, lost)) = d.summary.filter(|_| d.node == node) else {
            return false;
        };
        let given = record
            .arrivals
            .keys()
            .filter(|k| (k.0, k.1) == (node, window));
        let mut given = given.map(|k| k.2).peekable();
        given.peek().is_some() && given.all(|inputs| inputs != lost)
    })
}

/// When the node asked its log for the blocks of a session.
fn reads(record: &Record, node: usize) -> Vec<u64> {
    let all = record.reads_asked.iter().filter(|(_, n)| *n == node);
    all.map(|(at, _)| *at).collect()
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
    // after the sync, so the order does not depend on the one time of the seed, and at some of them it
    // takes the summary.
    let plan = Plan::generate(21_211_889).without(&[1, 2, 5, 7, 8]);
    let mut times: Vec<u64> = (49_500..51_100).step_by(100).collect();
    times.push(50_123);
    let mut another = 0;
    for at in times {
        let outcome = run_plan(&crash_moved(&plan, 2, at), Bugs::none()).unwrap();
        another += usize::from(froze_another_after_a_crash(&outcome.record, 2));
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
    }
    assert!(another > 0, "no crash took a summary");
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
    // against those of node 2: its last comes more than its own wait of 80 s after the one before, and
    // while the log of node 2 is open (60 s).
    let plan = Plan::generate(21_006_502).without(&[5, 6]);
    for at in (58_600..=78_600).step_by(2_500) {
        let outcome = run_plan(&crash_moved(&plan, 3, at), Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
        let (two, three) = (reads(&outcome.record, 2), reads(&outcome.record, 3));
        let last = |reads: &[u64]| (reads[reads.len() - 2], reads[reads.len() - 1]);
        let ((_, at_two), (before, at_three)) = (last(&two), last(&three));
        assert!(
            at_three > before + 100_000,
            "n3 waited for itself: {three:?}"
        );
        assert!(at_two.abs_diff(at_three) < 60_000, "{two:?} {three:?}");
    }
}

// REQ: OA-NOD-032
#[test]
fn a_window_that_left_memory_apart_is_settled_while_each_node_waits_for_the_log_of_the_other() {
    // Derivation: the plan of the test above, with the crash of node 3 at the seven times at which the
    // two honest nodes ended apart or agreed too late (checks (m), (i) and (n)) on one head or another
    // before a node kept the headers of the windows that leave its memory. Node 2's read at 81.6 s
    // fell in the loss and brought nothing, and node 3's at 67.5 s too, so neither read its log for the
    // other before 207 s. With the crash at 60.7 s the 18th window, of which node 0 gave them two
    // summaries, was still apart when the loss ended at 117.6 s and had left the memory of one: the
    // search was put off, the window was void at both at 224.6 s, and the 13 later windows node 0
    // split left memory behind it. Each node now compares the headers it kept: the window is void at
    // both within 5 s of the end of the loss, and neither has read its log since the loss began.
    // Without the headers (`Bug::NoKept`) check (m) fails.
    let plan = Plan::generate(21_006_502).without(&[5, 6]);
    let (seed, crowd) = (plan.seed, 0);
    let window = ToyScenario { seed, crowd }.first_window() + 17;
    for at in [59_400, 60_700, 61_100, 62_300, 65_700, 65_800, 68_000] {
        let outcome = run_plan(&crash_moved(&plan, 3, at), Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
        if at != 60_700 {
            continue;
        }
        let broken = run_plan(&crash_moved(&plan, 3, at), Bugs::none().with(Bug::NoKept)).unwrap();
        assert!(!failed_with(&broken.failures, 'm', "").is_empty());
        for node in [2, 3] {
            let void = outcome.record.notices.iter().find_map(|(t, n, notice)| {
                let it = matches!(notice, Notice::Voided { member: 0, window: w } if *w == window);
                (it && *n == node).then_some(*t)
            });
            assert!(void.is_some_and(|t| t < 122_570), "n{node}: {void:?}");
            let read = reads(&outcome.record, node);
            assert!(
                !read.iter().any(|t| (81_600..122_570).contains(t)),
                "{read:?}"
            );
        }
    }
}

// REQ: OA-NOD-032
#[test]
fn healthy_nodes_agree_beside_a_member_that_forges_and_waits_for_claims_of_windows_it_lacks() {
    // Derivation: member 2 gives two summaries of every window, and its claims show windows it does
    // not have, so the others do not read their logs for it (`tests/open_log.rs` has the plan). With
    // the feeds of 89 seeds of the 600 after the plan's own, two healthy nodes ended with different
    // checkpoints (check (i)) while no header was kept; five of them here. With the headers kept
    // all 600 pass.
    let base = Plan::generate(37_009_319).without(&[0, 2, 3, 4, 5, 6, 9, 11]);
    for feed in [7, 9, 25, 27, 143] {
        let mut plan = base.clone();
        plan.seed += feed;
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{feed}: {:?}",
            outcome.failures
        );
        let broken = run_plan(&plan, Bugs::none().with(Bug::NoKept)).unwrap();
        assert!(!failed_with(&broken.failures, 'i', "").is_empty(), "{feed}");
    }
}

// REQ: OA-NOD-023
#[test]
fn the_first_read_that_brings_a_member_and_no_report_is_not_waited_out() {
    // Derivation: seed 22100482 without the faults that are not needed. Node 0 reads its log for
    // node 2 at 128 s and adopts an old window again with a member it lacked, whose reports it
    // held all of: nothing is replayed. That was counted as a read for nothing, and node 0 did not
    // read for node 2 again before the end of the run, with the window apart. Now the
    // first such read of a member costs it no wait, and the read that brings the window is said to
    // have brought it: a `Gone` notice with a revision that replayed nothing.
    let plan = Plan::generate(22_100_482).without(&[0, 1, 2, 3, 5, 8, 10]);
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
        let published = &outcome.record.published;
        let last = |node, window| published.get(&(node, LaneKind::Compare, window))?.last();
        let apart = |window| match (last(0, window), last(3, window)) {
            (Some(a), Some(b)) => a.cover == b.cover && a.body != b.body,
            _ => false,
        };
        let mut windows = published.keys().map(|(_, _, window)| *window);
        assert!(windows.any(apart), "loss to {end} ms: no old claims apart");
    }
}

// REQ: OA-NOD-023
#[test]
fn a_set_written_while_the_block_of_its_window_is_read_is_the_one_the_node_goes_on_from() {
    // Derivation: a node reads its log, and while a block of it is on its way a revision writes a
    // newer set of a window of the block, which has left its memory. A proof against the liar then
    // takes a report of that set out again. A node that kept the set from before the revision sees no
    // change to its record, replays nothing, and holds another record than the others in every window
    // after it, with the same sets in its log: check (i) fails at the end of the run, or two honest
    // nodes say of each other that the record is false (check (a)).
    for (seed, not_needed) in [
        (26_209_515, &[0, 2, 3, 8, 9][..]),
        (26_305_527, &[1, 2][..]),
        (26_309_436, &[0, 1, 2][..]),
    ] {
        let plan = Plan::generate(seed).without(not_needed);
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "seed {seed}: {:?}",
            outcome.failures
        );
        let record = &outcome.record;
        let written = |(asked, node): &(u64, usize)| {
            let mut notices = record.notices.iter();
            let done = notices.find_map(|(at, n, notice)| {
                (n == node && at >= asked && matches!(notice, Notice::Deep { .. })).then_some(*at)
            });
            let on_its_way = *asked + 1..=done.unwrap_or(*asked);
            record.held_sets.iter().any(|((n, window), sets)| {
                let left = record.adopts.get(&(*node, window + 6));
                n == node
                    && left.is_some_and(|left| left < asked)
                    && sets.iter().skip(1).any(|(at, _)| on_its_way.contains(at))
            })
        };
        assert!(record.reads_asked.iter().any(written), "seed {seed}");
    }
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
    let mut another = 0;
    for at in times {
        let outcome = run_plan(&crash_moved(&plan, 3, at), Bugs::none()).unwrap();
        another += usize::from(froze_another_after_a_crash(&outcome.record, 3));
        assert!(
            outcome.failures.is_empty(),
            "crash at {at} ms: {:?}",
            outcome.failures
        );
    }
    assert!(another > 0, "no crash took a summary");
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
        let record = &outcome.record;
        let late = |node: usize, at: u64, window: u64| {
            let left = record.adopts.get(&(node, window + 6));
            left.is_some_and(|left| *left < at)
        };
        let voids = |node: usize| {
            let of = record.notices.iter().filter(move |(_, n, _)| *n == node);
            of.filter_map(|(at, _, notice)| match notice {
                Notice::Voided { window, .. } => Some((*at, *window)),
                _ => None,
            })
        };
        let out_of_order = (0..record.next.len()).any(|node| {
            let mut newest = 0;
            voids(node).any(|(at, window)| {
                let older = window < newest && late(node, at, window);
                newest = newest.max(window);
                older
            })
        });
        let first = [24_016_791, 24_007_051, 24_008_966];
        assert!(out_of_order || !first.contains(&seed), "{seed}: in order");
    }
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
        let record = &outcome.record;
        let ended = |node: usize| {
            let of = record.notices.iter().filter(|(_, n, _)| *n == node);
            of.filter_map(|(_, _, notice)| match notice {
                Notice::Revised { replayed, .. } => usize::try_from(*replayed).ok(),
                _ => None,
            })
            .max()
        };
        let mut nodes = record.log_pending.iter().enumerate();
        let never = nodes.any(|(node, (windows, ..))| *windows > ended(node).unwrap_or(0));
        assert!(never, "seed {seed}: every replay ended");
    }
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
    let record = &outcome.record;
    let mut arrivals = record.arrivals.iter();
    let ahead = arrivals.any(|((member, window, _, _, to), at)| {
        let come = record.adopts.get(&(*to, window - 5));
        *member == 2 && come.is_some_and(|come| come > at)
    });
    assert!(ahead, "no summary came more than 4 windows ahead");
}
