//! How long the healthy nodes may take to settle on one record, as checks (i), (n) and (r) of the simulator
//! count it: after a read of the log that a cut-off left empty, and in a run gone on with. And what
//! check (l) takes for such a read.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oa_node_check::machine::store::{frame, frames};
use oa_node_check::machine::{Bug, Bugs, Notice, TAG_ADOPT, TAG_REVISE, TICK_MS};
use oa_node_check::sim::check::{
    check, check_i_later, check_r_later, settle_ms, Failure, REQUIRED_WINDOWS, SETTLE_END_MS,
};
use oa_node_check::sim::plan::{Fault, Plan, WHOLE_RUN};
use oa_node_check::sim::run::run_plan;
use oa_node_check::sim::toy::ToyScenario;
use oa_node_check::sim::world::{Record, Scenario, World, END_MS};

fn scenario(plan: &Plan) -> ToyScenario {
    ToyScenario {
        seed: plan.seed,
        crowd: 0,
    }
}

/// A node that kept no header of the windows that left its memory, as for a window older than those
/// it keeps them of: a difference there waits for a read of its log.
fn log_only() -> Bugs {
    Bugs::none().with(Bug::NoKept)
}

/// The plan of a run gone on with to `SETTLE_END_MS`, and its record, of nodes with `bugs`.
fn gone_on_with(plan: &Plan, bugs: Bugs) -> (Plan, Record) {
    let scenario = scenario(plan);
    let mut longer = plan.clone();
    longer.faults.push(Fault::Memory {
        keep: plan.keep_windows(scenario.keep_windows()),
        run_ms: SETTLE_END_MS,
    });
    let record = World::new(&scenario, &longer, bugs).run().unwrap();
    (longer, record)
}

/// A plan in which node 1 gives two summaries of every window and node 3 cannot talk with nodes 0 and
/// 2 from 38.4 s to 110.5 s, with the feed of a seed.
fn cut_off(feed: u64) -> Plan {
    let mut plan = Plan::generate(35_708_088).without(&[0, 2, 6, 7, 9, 12, 13, 14]);
    plan.seed = feed;
    plan
}

fn failed(failures: &[Failure], check: char) -> bool {
    failures.iter().any(|f| f.check == check)
}

// REQ: OA-NOD-020
#[test]
fn checks_i_and_n_give_the_nodes_the_time_of_a_wait_after_a_read_made_while_they_were_cut_off() {
    // Derivation: nodes that compare what left memory from their logs only (`log_only`); with the headers
    // they keep, the same plans are settled inside the run and no time is asked for. Node 3 reads its log at 49.5 s, in the cut-off, and holds it to 109.5 s, so the read brings
    // nothing and its next for them is 80 s later, at 189.5 s. The windows the liar split are settled
    // after that, in replays of all of them, after the end of the run. The time
    // is that of the wait and `settle_ms`: 189.5 s and 80 + 38 + 3 ticks, 10 s and 1 s in the first; in
    // the second another read made in the cut-off, at 58.0 s, brought nothing either, so 198.0 s and
    // 80 + 40 + 3 ticks and 11 s.
    assert_eq!(settle_ms(189_517, 2), 132_000);
    assert_eq!(settle_ms(198_020, 2), 134_000);
    for (feed, asked_at) in [(35_709_798, 321_531), (35_708_107, 332_020)] {
        let plan = cut_off(feed);
        let kept = run_plan(&plan, Bugs::none()).unwrap();
        assert!(kept.failures.is_empty(), "{:?}", kept.failures);
        assert_eq!(kept.stats.settle_later, 0);
        let outcome = run_plan(&plan, log_only()).unwrap();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        let until = outcome.stats.settle_later;
        assert_eq!(outcome.stats.settled_later, (1, 0));
        assert_eq!(until / 100, asked_at / 100, "{until}");
        assert!((END_MS..until).contains(&outcome.stats.healed_ms));
        // Had the links been up, the same read would give no time: the check asks at the end.
        let mut up = plan.clone();
        let cuts = |fault: &Fault| matches!(fault, Fault::Partition { .. } | Fault::Loss { .. });
        up.faults.retain(|fault| !cuts(fault));
        let (failures, stats) = check(&scenario(&plan), &up, &outcome.record);
        assert!(failed(&failures, 'i'), "{failures:?}");
        assert_eq!(stats.settle_later, 0);
        // Were node 3 cut off to the end, its read at 189 s would bring nothing either and cost it 160
        // ticks: 409 s, and 80 + 82 + 3 ticks and 11 s.
        let mut cut = plan.clone();
        cut.faults.push(Fault::Partition {
            side: 1 << 3,
            from: 38_000,
            to: END_MS,
        });
        let mut twice = outcome.record.clone();
        let brought = |n: usize, notice: &Notice| n == 3 && matches!(notice, Notice::Gone { .. });
        twice.notices.retain(|(_, n, notice)| !brought(*n, notice));
        let (_, stats) = check(&scenario(&plan), &cut, &twice);
        assert_eq!(stats.settle_later / 1_000, 585);
        // A run in which only windows that left memory are apart is asked at that time too.
        let mut claimed = outcome.record.clone();
        let of_0 = claimed.published.clone();
        for ((_, lane, w), published) in &mut claimed.published {
            if let Some(same) = of_0.get(&(0, *lane, *w)) {
                published.clone_from(same);
            }
        }
        let (failures, stats) = check(&scenario(&plan), &plan, &claimed);
        assert!(!failed(&failures, 'i') && !failed(&failures, 'n'));
        assert_eq!(stats.settle_later, until);
        // A node that is apart when the time is over is found then.
        let (longer, mut record) = gone_on_with(&plan, log_only());
        let asked = |record: &Record| check_i_later(&scenario(&plan), &longer, record, until);
        assert_eq!(asked(&record), (true, None));
        let window = scenario(&plan).first_window() + 24;
        record.held_sets.get_mut(&(3, window)).unwrap().pop();
        assert_eq!(asked(&record).1.map(|f| f.check), Some('i'));
        let broken = run_plan(&plan, Bugs::none().with(Bug::NoOldSearch)).unwrap();
        assert!(failed(&broken.failures, 'i'), "{:?}", broken.failures);
    }
}

// REQ: OA-NOD-020
#[test]
fn check_m_gives_the_nodes_the_time_of_such_a_wait_too() {
    // Derivation: the cut-off and the nodes of the test above, with node 1 flooding from 60 s on. In the first run
    // the nodes are apart until 264 s, and in the second a window ready at 145 s is apart 17 s
    // later (`flood_lag_ms`), when node 3 still waits for its read, and the same at 250 s. With the flood from the start no node
    // waits, and the windows of the cut-off are the same at 165 s in the third run and 176 s in the
    // fourth, inside the bound of check (n) (182.5 s): a window ready at 145 s has its own 17 s after
    // that, and is the same at 169 s and 187 s.
    for (feed, from) in [
        (35_708_045, 60_000),
        (35_708_003, 60_000),
        (35_709_001, 0),
        (35_709_573, 0),
    ] {
        let mut plan = cut_off(feed);
        plan.faults.push(Fault::Flood {
            node: 1,
            from,
            to: WHOLE_RUN,
        });
        let outcome = run_plan(&plan, log_only()).unwrap();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        let healing = outcome.stats.healing;
        assert!(healing.asked + healing.later > 0, "{healing:?}");
        let broken = run_plan(&plan, Bugs::none().with(Bug::NoOldSearch)).unwrap();
        assert!(failed(&broken.failures, 'm'), "{:?}", broken.failures);
    }
}

// REQ: OA-NOD-020
#[test]
fn check_l_counts_what_the_first_blocks_of_a_read_brought_and_nothing_from_before_the_read() {
    // Derivation: a record written from a run without a fault. Node 0 asks for the blocks of its log at
    // 140.0 s, goes back to a window older than its memory in the millisecond before the last of them
    // comes, and says `Deep` then. It reads again 80 s later, for the same member, less than the 126 s
    // after which a read for nothing may be made again. The first brought something, so the second is no
    // second one for nothing. With the same return a millisecond before the read was asked for, the read
    // brought nothing, and the check fails.
    let plan = Plan {
        seed: 3,
        members: 3,
        faults: Vec::new(),
    };
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let first = scenario(&plan).first_window();
    let read = |at: u64| {
        let asked_by = 1 << 2;
        (
            at,
            0,
            Notice::Deep {
                from: first,
                asked_by,
            },
        )
    };
    for (back, fails) in [(140_039, false), (139_999, true)] {
        let mut record = outcome.record.clone();
        record.reads_asked = vec![(140_000, 0), (220_000, 0)];
        record.notices.extend([
            (back, 0, Notice::Gone { first }),
            read(140_040),
            read(220_040),
        ]);
        let (failures, _) = check(&scenario(&plan), &plan, &record);
        assert_eq!(failed(&failures, 'l'), fails, "{back}: {failures:?}");
    }
}

/// The record with the frames of node 3's log that `gone` picks left out.
fn without_frames(mut record: Record, gone: impl Fn(&[u8]) -> bool) -> Record {
    let (log, _) = &mut record.disks[3];
    let (all, _, _) = frames(log);
    let kept = all.iter().filter(|p| !gone(p)).flat_map(|p| frame(p));
    *log = kept.collect();
    record
}

// REQ: OA-NOD-020
#[test]
fn check_r_asks_for_the_same_record_and_not_only_for_the_same_sets() {
    // Derivation: the nodes of seed 24110362 hold different reports at the end of the run, and the
    // same at 500 s, so (r) passes. The same run fails it when node 3 never took the last value of the
    // 15th window in, and when the sets of its log are the same and its checkpoints of every window
    // after that are of another record. The check compares the sets of the windows of the first 220 s
    // only and says so: when node 3 lacks a later window too, it names that one.
    let plan = Plan::generate(24_110_362).without(&[0, 2, 3, 5, 6, 7]);
    let first = scenario(&plan).first_window();
    let (longer, record) = gone_on_with(&plan, Bugs::none());
    assert_eq!(check_r_later(first, &longer, &record), None);
    let mut other = record.clone();
    for ((node, _, w), published) in &mut other.published {
        if *node == 3 && *w > first + 14 {
            published.iter_mut().for_each(|p| p.body.root[0] ^= 1);
        }
    }
    let later = first + REQUIRED_WINDOWS + 10;
    let adopts_it = |p: &[u8]| {
        matches!(p.first(), Some(&(TAG_ADOPT | TAG_REVISE))) && p[1..9] == later.to_le_bytes()
    };
    let failure = check_r_later(first, &longer, &without_frames(other, adopts_it)).unwrap();
    assert_eq!(failure.check, 'r');
    for text in [
        format!(
            "no checkpoint of a window from {} on",
            first + REQUIRED_WINDOWS
        ),
        format!("the first later window they hold different members or reports of is {later} "),
    ] {
        assert!(failure.text.contains(&text), "{failure}");
    }
    let apart = without_frames(record, |p| p.first() == Some(&TAG_REVISE));
    let failure = check_r_later(first, &longer, &apart).unwrap();
    assert!(failure
        .text
        .contains("hold different members or reports of window"));
}

/// The record with another value of node 1 for `window` that reached nodes 0 and 2 at `came` (and, a
/// summary every node refuses, in a form to take at `refused`), which node 0 took in at `held` and
/// has said no checkpoint with.
fn with_late_value(
    clean: &Record,
    window: u64,
    (came, refused): (u64, Option<Option<u64>>),
    held: u64,
) -> Record {
    let mut record = clean.clone();
    for node in [0, 2] {
        let value = (1, window, [7; 32], 3, node);
        record.arrivals.insert(value, came);
        if let Some(taken) = refused {
            record.over_cap.insert(value, taken);
        }
    }
    let other = *record.held_sets[&(0, window + 1)].last().unwrap();
    let sets = record.held_sets.get_mut(&(0, window)).unwrap();
    let whole = sets.last().unwrap().1;
    assert_ne!(other.1, whole);
    *sets = vec![other, (held, whole)];
    for ((node, ..), published) in &mut record.published {
        for checkpoint in published.iter_mut().filter(|_| *node == 0) {
            checkpoint.body.inputs = [9; 32];
        }
    }
    record
}

// REQ: OA-NOD-020
#[test]
fn check_i_counts_a_late_value_from_when_a_node_may_take_it_and_gives_its_checkpoint_a_tick() {
    // Derivation: a record written from a run without a fault but the two summaries node 1 gives of
    // each window. Another value of node 1 for the third window reaches nodes 0 and 2, long after the
    // window left their memory; node 0 took it in at `held` and has not said a checkpoint with it yet.
    // The nodes have `settle_ms` from the value on: 80 + 46 + 3 ticks, 10 s and 1 s after 223 s and
    // 226 s alike. (1) Not taken in by the end, or (2) in the last tick, when the checkpoint waits for the
    // sync, the check asks then. (3) Held for more than a tick, a checkpoint not sent fails. (4) A
    // summary of more reports than a window holds came at 11 s and was refused: the time counts from its
    // header, which came at 223 s. (5) Without the header, or (6) had the first been one to take,
    // nothing came late, and the nodes are held to the end of the run.
    let plan = Plan {
        seed: 7,
        members: 4,
        faults: vec![Fault::TwoSummaries {
            node: 1,
            from: 5_000,
            to: 40_000,
        }],
    };
    let scenario = scenario(&plan);
    let clean = run_plan(&plan, Bugs::none()).unwrap();
    assert!(clean.failures.is_empty(), "{:?}", clean.failures);
    let window = scenario.first_window() + 2;
    let in_time = END_MS - TICK_MS / 2;
    for (came, refused, held, until) in [
        (226_000, None, END_MS + 1, Some(366_000)),
        (226_000, None, in_time, Some(366_000)),
        (226_000, None, END_MS - TICK_MS - 1, None),
        (11_000, Some(Some(223_030)), in_time, Some(363_030)),
        (11_000, Some(None), in_time, None),
        (11_000, None, in_time, None),
    ] {
        let record = with_late_value(&clean.record, window, (came, refused), held);
        let (failures, stats) = check(&scenario, &plan, &record);
        let case = format!("came at {came}, {refused:?}, held at {held}");
        assert_eq!(failed(&failures, 'i'), until.is_none(), "{case}");
        assert_eq!(stats.settle_later, until.unwrap_or(0), "{case}");
    }
}

// REQ: OA-NOD-020, OA-NOD-023
#[test]
fn check_i_counts_a_value_that_came_inside_the_margin_from_when_the_node_holds_it() {
    // Derivation: the record of the test above. A value of node 1 for the third window reaches nodes 0
    // and 2 one second after the window left their memory (the adoption of the ninth window), so
    // within `DEEP_MARGIN` (2) windows of it: a node neither keeps such a summary nor reads its log
    // for it, and can take the value only when it is given again. (1) The nodes first hold a
    // summary of node 1 for the window at 226 s: they have `settle_ms` from there, to 366 s, as for a
    // value that came then. (2) They never hold one after it came, or (3) it came a second after the
    // eleventh window was adopted, when the log is read for it: the time counts from when it came,
    // is long over at the end of the run, and the check fails. Counted from the arrival in (1) too,
    // a node whose frames are late for a minute after it gave the summary has no time at all.
    let plan = Plan {
        seed: 7,
        members: 4,
        faults: vec![Fault::TwoSummaries {
            node: 1,
            from: 5_000,
            to: 40_000,
        }],
    };
    let scenario = scenario(&plan);
    let clean = run_plan(&plan, Bugs::none()).unwrap();
    let window = scenario.first_window() + 2;
    let adopted = |back: u64| [0, 2].map(|node| clean.record.adopts[&(node, window + back)]);
    let (left, past) = (adopted(6), adopted(8));
    let inside = left[0].max(left[1]) + 1_000;
    let outside = past[0].max(past[1]) + 1_000;
    assert!(inside < past[0].min(past[1]), "{left:?} {past:?}");
    let in_time = END_MS - TICK_MS / 2;
    for (came, kept, until) in [
        (inside, Some(226_000), Some(366_000)),
        (inside, None, None),
        (outside, Some(226_000), None),
    ] {
        let mut record = with_late_value(&clean.record, window, (came, None), in_time);
        for node in [0, 2] {
            record.kept.remove(&(node, 1, window));
            if let Some(kept) = kept {
                record.kept.insert((node, 1, window), kept);
            }
        }
        let (failures, stats) = check(&scenario, &plan, &record);
        let case = format!("came at {came}, kept at {kept:?}");
        assert_eq!(failed(&failures, 'i'), until.is_none(), "{case}");
        assert_eq!(stats.settle_later, until.unwrap_or(0), "{case}");
    }
}
