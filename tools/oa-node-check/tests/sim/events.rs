//! Plans of seeds that once found a fault, each with what took place in it: a change of what the nodes
//! send can take the event out of the plan, and the test then says so and not that all is well.

use super::*;
use oa_node_check::sim::check::PROMPT_MS;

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
    // the feeds of 101 seeds of the 600 after the plan's own, two healthy nodes end with different
    // checkpoints (check (i)) when no header is kept (the planted bug `no-kept`); five of them
    // here. With the headers kept all 600 pass.
    let base = Plan::generate(37_009_319).without(&[0, 2, 3, 4, 5, 6, 9, 11]);
    for feed in [7, 28, 36, 40, 49] {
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

/// Plan B of OA-NOD-059: the plan of a seed with node 1 on battery from 40 to 100 s and its frames
/// late from 103 to 170 s.
fn battery_then_late_frames(seed: u64) -> Plan {
    let battery = Fault::Power {
        node: 1,
        from: 40_000,
        to: 100_000,
    };
    let late = Fault::Late {
        node: 1,
        from: 103_000,
        to: 170_000,
    };
    Plan::generate(seed).with(battery).with(late)
}

// REQ: OA-NOD-032
#[test]
fn a_node_whose_frames_are_late_blames_nobody_for_a_proof_it_has_not_gone_back_over() {
    // Derivation: seed 1282 with battery and late frames at node 1. Member 4 gives two summaries of
    // every window. Node 1 is back at 100 s, adopts four of the windows it skipped, and from 104 s
    // is handed the proofs against member 4 for windows it holds in memory and adopted with the
    // member. Its frames are late from 103 s, so it goes back over none of them before 170 s. It
    // then began a search with a healthy peer whose claim showed its members and another record, was
    // answered with the proofs it held, and after three searches said that the peer's record was not
    // what its summaries make. It begins no search now while such a proof waits; all pass.
    let plan = battery_then_late_frames(1282);
    assert!(plan.to_string().contains("two summaries n4 from 26449 ms"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    let record = &outcome.record;
    let late = 103_000..170_000;
    let proofs = record
        .notices
        .iter()
        .filter_map(|(at, n, notice)| match notice {
            Notice::Voided { member: 4, window } if *n == 1 && late.contains(at) => {
                Some((*at, *window))
            }
            _ => None,
        });
    let adopted = |(at, w): &(u64, u64)| record.adopts.get(&(1, *w)).is_some_and(|t| t < at);
    let waited: Vec<u64> = proofs.filter(adopted).map(|(_, w)| w).collect();
    assert!(waited.len() >= 4, "{waited:?}");
    for window in &waited {
        let sets = record.held_sets.get(&(1, *window)).unwrap();
        let void =
            |held: &Option<(Cell, u64)>| held.is_some_and(|(cell, _)| cell.void >> 4 & 1 == 1);
        let first = sets.iter().find(|(_, held)| void(held));
        assert!(
            first.is_none_or(|(at, _)| *at >= 170_000),
            "{window}: {sets:?}"
        );
    }
    let blames = |notice: &Notice| matches!(notice, Notice::Record { .. });
    let blamed: Vec<_> = record.notices.iter().filter(|n| blames(&n.2)).collect();
    assert!(blamed.is_empty(), "{blamed:?}");
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

/// Whether check (o) fails for `window` at node 1 on the record with its adoption moved to `at`.
fn late_at(seed: u64, plan: &Plan, record: &Record, window: u64, at: u64) -> bool {
    let mut record = record.clone();
    record.adopts.insert((1, window), at);
    let (failures, _) = check(&ToyScenario { seed, crowd: 0 }, plan, &record);
    let text = format!("n1 adopted window {window} at");
    let mut found = failures.iter();
    found.any(|f| f.check == 'o' && f.text.contains(&text))
}

// REQ: OA-NOD-021, OA-NOD-028
#[test]
fn a_node_that_catches_up_and_is_refused_a_summary_it_asks_again_is_held_to_the_end_of_the_wait() {
    // Derivation: seed 643 with battery and late frames at node 1. Member 3 floods: its summary of
    // window 34 reaches node 1 at 128 s, 52 s before the window is ready, while the node is held at
    // window 10 and keeps no summary more than four windows ahead. The node catches up from 171 s at
    // two windows a tick and takes the member's summaries of 20 windows in 10 s, of a bucket that
    // holds 11 and fills one a window period: the member's budget is out at 178 s, its summary of
    // window 34 is refused when the node asks again, and the node adopts the window without the
    // member at 197 s, the end of the wait for a silent one, and holds the summary 6 s later. Check
    // (o) took the arrival at 128 s for the time the node had the summary; it counts from when the
    // node first held it (`tests/check_o.rs`), or from the end of the wait as here, and holds the
    // node to `PROMPT_MS` from there and no more.
    let plan = battery_then_late_frames(643);
    assert!(plan.to_string().contains("flood n3 from 573 ms"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario {
        seed: 643,
        crowd: 0,
    }
    .first_window();
    let record = &outcome.record;
    let window = first + 34;
    let arrivals = record.arrivals.iter();
    let of_member = arrivals.filter(|((m, w, _, _, to), _)| (*m, *w, *to) == (3, window, 1));
    let came = of_member.map(|(_, at)| *at).min().unwrap();
    let near = record.adopts[&(1, window - 5)];
    assert!(came < 170_000 && near > 170_000, "{came} {near}");
    let budget = |(at, n, notice): &(u64, usize, Notice)| {
        *n == 1 && (170_000..near).contains(at) && *notice == Notice::Budget { member: 3 }
    };
    assert!(record.notices.iter().any(budget));
    let (kept, adopted) = (record.kept[&(1, 3, window)], record.adopts[&(1, window)]);
    let waited = nominal_ready_ms(first, window).max(record.adopts[&(1, window - 6)]) + 10_000;
    assert!(
        adopted == waited && waited < kept,
        "{adopted} {kept} {waited}"
    );
    assert!(!late_at(643, &plan, record, window, waited + PROMPT_MS));
    assert!(late_at(643, &plan, record, window, waited + PROMPT_MS + 1));
}

// REQ: OA-NOD-021
#[test]
fn a_node_that_catches_up_waits_for_a_member_from_when_it_comes_to_the_window() {
    // Derivation: seed 1354 with battery and late frames at node 1. Member 2 is dead and member 0
    // floods and lists reports it does not serve, so node 1 waits for it in every window as long as
    // for a silent member. The wait counts from when the node froze its own summary, and it
    // freezes those of the six windows from the one it adopts next: it adopts window 29 at 197 s,
    // seven seconds after window 35 was ready, freezes window 35 then and adopts it at 207 s. Check
    // (o) counted the wait from the readiness of the window; it counts from the later of that and
    // the adoption of the window six before, and holds the node to `PROMPT_MS` from its end.
    let plan = battery_then_late_frames(1354);
    assert!(plan.to_string().contains("dead n2 from 16973 ms"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario {
        seed: 1354,
        crowd: 0,
    }
    .first_window();
    let record = &outcome.record;
    let window = first + 35;
    let near = record.adopts[&(1, window - 6)];
    assert!(near > nominal_ready_ms(first, window), "{near}");
    assert_eq!(record.adopts[&(1, window)], near + 10_000);
    assert!(!late_at(
        1354,
        &plan,
        record,
        window,
        near + 10_000 + PROMPT_MS
    ));
    assert!(late_at(
        1354,
        &plan,
        record,
        window,
        near + 10_000 + PROMPT_MS + 1
    ));
}

// REQ: OA-NOD-021
#[test]
fn a_window_queued_behind_one_that_waits_for_a_member_counts_from_the_adoption_of_that_one() {
    // Derivation: seed 1354 with battery and late frames at node 1, the plan of the test above.
    // Window 35 waits for member 0 to the end of the wait for a silent member and is adopted at
    // 207 s. The node holds every summary of window 36 at 198.0 s and adopts it in the same step:
    // the lane adopts in order. Check (o) counted a window from the one before it only when that
    // one was skipped or held back; it does so for every window, and holds the node to `PROMPT_MS`
    // from there.
    let plan = battery_then_late_frames(1354);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario {
        seed: 1354,
        crowd: 0,
    }
    .first_window();
    let record = &outcome.record;
    let window = first + 36;
    let before = record.adopts[&(1, window - 1)];
    assert_eq!(record.adopts[&(1, window)], before);
    let held = [0, 3].map(|m| record.kept[&(1, m, window)]);
    assert!(held.iter().all(|at| at + PROMPT_MS < before), "{held:?}");
    assert!(!late_at(1354, &plan, record, window, before + PROMPT_MS));
    assert!(late_at(1354, &plan, record, window, before + PROMPT_MS + 1));
}

/// When a summary of node 1 for the window first came to the node.
fn came_from_node_1(record: &Record, window: u64, node: usize) -> Option<u64> {
    let arrivals = record.arrivals.iter();
    let of = arrivals.filter(|((m, w, _, _, to), _)| (*m, *w, *to) == (1, window, node));
    of.map(|(_, at)| *at).min()
}

// REQ: OA-NOD-023
#[test]
fn peers_that_read_their_logs_for_a_node_whose_frames_are_late_ask_it_for_its_summaries() {
    // Derivation: seeds 803 and 976 with battery and late frames at node 1. In 803 the node crashes
    // at 98.8 s and starts again at 105.2 s; in 976 it is cut off from the rest from 91.6 to 103.3
    // s. Its frames are late from 103 s to 170 s: it freezes windows 6 onward and adopts none, so
    // no checkpoint of it shows them. In 803 its summaries of windows 6 to 8 reach nodes 0 and 2
    // at 105.2 s; in 976 it asks them about those windows. The windows left the peers' memory more
    // than two windows before, so each reads its log, by 106 s. A node asked then only for what a
    // claim shows: the read brought nothing, node 1 was told to wait 80 ticks past the 60 of the
    // read, the next read came at 245 s, and the run ended at 250 s with the nodes apart. They ask
    // node 1 now: each holds its summaries of the three windows within 5 s of its read (in 976 they
    // first come then), and reads again 80 s after the first, when node 1 has caught up and its
    // claims show the rest.
    for seed in [803u64, 976] {
        let plan = battery_then_late_frames(seed);
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(
            outcome.failures.is_empty(),
            "{seed}: {:?}",
            outcome.failures
        );
        let first = ToyScenario { seed, crowd: 0 }.first_window();
        let record = &outcome.record;
        for node in [0, 2] {
            let asked = record.reads_asked.iter();
            let mut reads = asked.filter(|(at, n)| *n == node && *at > 103_000);
            let read = reads.next().unwrap().0;
            assert!(read < 107_000, "{seed} n{node}: {read}");
            let came = came_from_node_1(record, first + 6, node).unwrap();
            assert_eq!(came < read, seed == 803, "{seed} n{node}: {came} {read}");
            for w in 6..9 {
                let kept = record.kept[&(node, 1, first + w)];
                let soon = (read..read + 5_000).contains(&kept);
                assert!(soon, "{seed} n{node} w{w}: {kept} {read}");
            }
            let again = reads.next().unwrap().0;
            assert!(again <= read + 81_000, "{seed} n{node}: {again}");
        }
    }
}

// REQ: OA-NOD-020, OA-NOD-023
#[test]
fn a_summary_that_came_while_its_window_was_neither_held_nor_read_for_is_held_when_given_again() {
    // Derivation: seed 967 with battery and late frames at node 1, which gives partial reports.
    // Back from battery at 100 s it gives its summaries of windows 6 to 11, which reach nodes 0, 2
    // and 3 at 100.04 s. Window 10 left their memory 40 ms before, with the adoption of window 16,
    // and is within `DEEP_MARGIN` (2) windows of it: its summary is neither kept nor read for, and
    // node 1, whose frames are late from 103 s, shows it in no claim before 170 s. The nodes hold
    // it only after that, more than 70 s after it came, and have gone back over the window by 247
    // s, 3 s before the run ends. Should they be later, check (i) gives a value that came so its
    // time from when a node holds it, not from its arrival (`tests/check_settle.rs`). With the
    // planted bug `ask-listers-only`, which leaves nodes 0 and 2 with different members, the plan
    // fails (i).
    let plan = battery_then_late_frames(967);
    assert!(plan.to_string().contains("partial reports n1 from 7166 ms"));
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = ToyScenario {
        seed: 967,
        crowd: 0,
    }
    .first_window();
    let record = &outcome.record;
    let window = first + 10;
    for node in [0, 2, 3] {
        let came = came_from_node_1(record, window, node).unwrap();
        let left = record.adopts[&(node, window + 6)];
        let past = record.adopts[&(node, window + 8)];
        assert!(left <= came && came < past, "n{node}: {left} {came} {past}");
        let kept = record.kept[&(node, 1, window)];
        assert!(kept > 170_000, "n{node}: {kept}");
    }
    let planted = run_plan(&plan, Bugs::none().with(Bug::AskListersOnly)).unwrap();
    let apart = |f: &Failure| f.check == 'i';
    assert!(planted.failures.iter().any(apart), "{:?}", planted.failures);
}
