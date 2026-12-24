//! How long the healthy nodes may take to settle on one record, as checks (i), (n) and (r) of the simulator
//! count it: after a read of the log that a cut-off left empty, and in a run gone on with. And what
//! check (l) takes for such a read.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oa_node_check::machine::store::{frame, frames};
use oa_node_check::machine::{Bug, Bugs, Notice, TAG_ADOPT, TAG_REVISE};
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

/// The plan of a run gone on with to `SETTLE_END_MS`, and its record.
fn gone_on_with(plan: &Plan) -> (Plan, Record) {
    let scenario = scenario(plan);
    let mut longer = plan.clone();
    longer.faults.push(Fault::Memory {
        keep: plan.keep_windows(scenario.keep_windows()),
        run_ms: SETTLE_END_MS,
    });
    let record = World::new(&scenario, &longer, Bugs::none()).run().unwrap();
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
    // Derivation: node 3 reads its log at 49.5 s, in the cut-off, and holds it to 109.5 s, so the read brings
    // nothing and its next for them is 80 s later, at 189.5 s. The windows the liar split are settled
    // after that, in replays of all of them. In the first run a session of nodes 0 and 2 for the liar
    // has just ended, and the records are the same at 298 s; in the second they are at 256 s. The time
    // is that of the wait and `settle_ms`: 189.5 s and 80 + 38 + 3 ticks, 10 s and 1 s in the first; in
    // the second another read made in the cut-off, at 58.0 s, brought nothing either, so 198.0 s and
    // 80 + 40 + 3 ticks and 11 s.
    assert_eq!(settle_ms(189_517, 2), 132_000);
    assert_eq!(settle_ms(198_020, 2), 134_000);
    for (feed, asked_at) in [(35_708_045, 321_517), (35_708_107, 332_020)] {
        let plan = cut_off(feed);
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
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
        let (longer, mut record) = gone_on_with(&plan);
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
    // Derivation: the cut-off of the test above, with node 1 flooding from 60 s on. In the first run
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
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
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
    // Derivation: in seed 31306605 node 3 asks for the blocks of its log at 140.0 s, goes back to a
    // window older than its memory in the millisecond the last of them comes, and says `Deep` then. It
    // reads again 80 s later, for member 2. Had the first been for member 2 as well, it brought
    // something, so the second is no second one for nothing. With the same return a millisecond before
    // the read was asked for, the read brought nothing, and the check fails.
    let (node, read) = (3, 140_040);
    let plan = Plan::generate(31_306_605).without(&[4, 5, 7]);
    let outcome = run_plan(&plan, Bugs::none()).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let mut record = outcome.record;
    let asked = record
        .reads_asked
        .iter()
        .rfind(|(at, n)| *n == node && *at <= read);
    let (asked, _) = *asked.unwrap();
    for (at, n, notice) in &mut record.notices {
        match notice {
            Notice::Deep { asked_by, .. } if (*at, *n) == (read, node) => *asked_by = 1 << 2,
            _ => {}
        }
    }
    let (failures, _) = check(&scenario(&plan), &plan, &record);
    assert!(!failed(&failures, 'l'), "{failures:?}");
    let gone = record.notices.iter_mut().find(|(at, n, notice)| {
        *n == node && *at >= asked && matches!(notice, Notice::Gone { .. })
    });
    let gone = gone.unwrap();
    assert!(gone.0 <= read, "gone back at {} ms", gone.0);
    gone.0 = asked - 1;
    let (failures, _) = check(&scenario(&plan), &plan, &record);
    assert!(failed(&failures, 'l'), "{failures:?}");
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
    let (longer, record) = gone_on_with(&plan);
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
