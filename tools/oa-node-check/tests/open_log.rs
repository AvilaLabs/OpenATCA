//! What a node does with its log open: for a member that waits, while it is open for another
//! (OA-NOD-023), and with a block of it that is still on its way (OA-NOD-037).
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oa_node_check::machine::{
    summary_bytes, summary_of, Action, Auth, Bug, Bugs, Config, Engine, Event, File, Machine,
    Message, Notice, REPLAY_BLOCKS, SESSION_BLOCKS,
};
use oa_node_check::sim::auth::SimAuth;
use oa_node_check::sim::plan::{Fault, Plan, WHOLE_RUN};
use oa_node_check::sim::run::run_plan;
use oa_node_check::sim::toy::{ToyEngine, ToyItem, ToyScenario, EPOCH_MS};
use oa_node_check::sim::world::Scenario;
use oa_record::SHADOW_MATCHES;
use std::sync::Arc;

const SCENARIO: ToyScenario = ToyScenario { seed: 7, crowd: 0 };

/// Node 0 of three, with the log it wrote and what it did since it was last asked.
struct Node {
    m: Machine<ToyEngine>,
    auth: Arc<SimAuth>,
    log: Vec<u8>,
    did: Vec<Action<ToyItem>>,
    /// The byte ranges the disk gives only later, and what it has not given of them.
    slow: Vec<(u64, u64)>,
    owed: Vec<Event<<ToyEngine as Engine>::Input, ToyItem>>,
}

impl Node {
    /// It keeps 2 windows (blocks of 2) and has adopted those of 300 s alone. It keeps no header of a
    /// window that left memory (`Bug::NoKept`), so that a question for headers is one for its log, as
    /// it is for a window older than those a node keeps them of.
    fn alone() -> Self {
        let cfg = Config {
            id: 0,
            members: 3,
            first_window: SCENARIO.first_window(),
            shadow_required: SHADOW_MATCHES,
            keep_windows: 2,
            bugs: Bugs::none().with(Bug::NoKept),
        };
        let auth = Arc::new(SimAuth::new(7));
        let m = Machine::new(cfg, SCENARIO.engine(0).unwrap(), auth.clone()).unwrap();
        let mut node = Self {
            m,
            auth,
            log: Vec::new(),
            did: Vec::new(),
            slow: Vec::new(),
            owed: Vec::new(),
        };
        node.give(Event::Start {
            fresh: true,
            log: Vec::new(),
            marks: Vec::new(),
            revoked: Vec::new(),
            on_mains: true,
            runtime_left_s: 0,
        });
        for cutoff in 0..300u64 {
            let receipt = i64::try_from((EPOCH_MS + (cutoff + 1) * 1_000 + 30) * 1_000_000);
            let keep = vec![true; SCENARIO.reports(cutoff)];
            node.give(Event::Feed(SCENARIO.input(cutoff, receipt.unwrap(), &keep)));
            node.give(Event::Tick);
        }
        node
    }

    /// An event, with every sync and read of the log it asks for done at once, but for those of `slow`.
    fn give(&mut self, event: Event<<ToyEngine as Engine>::Input, ToyItem>) {
        let mut events = vec![event];
        while let Some(event) = events.pop() {
            for action in self.m.handle(event) {
                match &action {
                    Action::Write {
                        file: File::Log,
                        bytes,
                    } => self.log.extend_from_slice(bytes),
                    Action::Sync { token } => events.push(Event::DiskDone { token: *token }),
                    Action::ReadLog { offset, len } => {
                        let from = usize::try_from(*offset).unwrap();
                        let to = from + usize::try_from(*len).unwrap();
                        let bytes = self.log.get(from..to).unwrap().to_vec();
                        let read = Event::LogRead {
                            offset: *offset,
                            bytes,
                        };
                        let slow = self.slow.iter().any(|(a, z)| (*a..*z).contains(offset));
                        if slow { &mut self.owed } else { &mut events }.push(read);
                    }
                    _ => {}
                }
                self.did.push(action);
            }
        }
    }

    /// `from` asks for the headers of the first window of `block`. Whether they were given.
    fn asks(&mut self, from: usize, block: u64) -> bool {
        let answers = |did: &[Action<ToyItem>]| {
            let heads = did.iter().filter(
                |a| matches!(a, Action::Send { to, message: Message::Heads { .. } } if *to == from),
            );
            heads.count()
        };
        let before = answers(&self.did);
        let windows = vec![SCENARIO.first_window() + 2 * block];
        self.give(Event::Message {
            from,
            message: Message::HeadsAsk { windows },
        });
        answers(&self.did) > before
    }

    fn told(&self, peer: usize) -> usize {
        let waits = self.did.iter().filter(
            |a| matches!(a, Action::Send { to, message: Message::LogWait { .. } } if *to == peer),
        );
        waits.count()
    }

    fn sessions(&self) -> usize {
        let deep = |a: &&Action<ToyItem>| matches!(a, Action::Publish(Notice::Deep { .. }));
        self.did.iter().filter(deep).count()
    }
}

// REQ: OA-NOD-023
#[test]
fn a_member_that_waits_is_served_from_the_places_of_an_open_session_that_the_others_leave() {
    // Derivation: member 1 waits, so its question alone opens no log and it is told the wait. Member 2
    // asks for block 0, which opens it. Member 1 then asks for the next two blocks it wants every
    // tick and has the three places left. Member 2 asks for seven blocks more, each until it is
    // answered: a block of member 1 gives way at once, and one of member 2 after `SESSION_STAY`. So
    // member 2 has each answer in the tick it has it in when member 1 asks nothing. All of it is one
    // session, and member 1 is not told the wait again while it has a place.
    let run = |liar: bool| {
        let mut node = Node::alone();
        node.did.clear();
        node.give(Event::Message {
            from: 1,
            message: Message::LogWait { ticks: 500 },
        });
        node.asks(1, 20);
        node.give(Event::Tick);
        assert_eq!((node.sessions(), node.told(1)), (0, 1));
        node.asks(2, 0);
        node.give(Event::Tick);
        assert_eq!(node.sessions(), 1);
        let (mut served, mut answered) = (0, Vec::new());
        let mut wanted = 10;
        for t in 0..45 {
            if liar {
                served += usize::from(node.asks(1, 20 + served as u64));
                node.asks(1, 21 + served as u64);
                assert!(node.told(1) == 1 || served as u64 == SESSION_BLOCKS - 1);
            }
            if t >= 3 && wanted < 17 && node.asks(2, wanted) {
                answered.push(t);
                wanted += 1;
            }
            node.give(Event::Tick);
        }
        assert_eq!(node.sessions(), 1);
        assert_eq!(node.told(1) > 1, liar);
        (served, answered)
    };
    let (served, with) = run(true);
    let (_, without) = run(false);
    assert_eq!(without.len(), 7);
    assert_eq!(with, without);
    assert_eq!(served as u64, SESSION_BLOCKS - 1);
}

// REQ: OA-NOD-023
#[test]
fn healthy_nodes_agree_when_the_logs_are_opened_for_a_member_that_forges() {
    // Derivation: in both plans one member gives two summaries of every window. In the first, node 3 is
    // cut off from nodes 0 and 2 to 110.5 s, so that its read of the log is empty and they wait for one
    // another; the windows that differ are read in the sessions the forger causes later. Told to wait
    // instead, they are apart until 298 s, past the time of check (n). In the second the forger's claims
    // also show windows it does not have, and it waits for that. Read for like those of the members that
    // do not wait, its claims keep the two healthy nodes apart to 500 s (check (r)).
    let mut empty_read = Plan::generate(35_708_088).without(&[0, 2, 6, 7, 9, 12, 13, 14]);
    empty_read.seed = 35_708_096;
    let false_claims = Plan::generate(37_009_319).without(&[0, 2, 3, 4, 5, 6, 9, 11]);
    // The forger, the end of the cut-off, the two that read for the forger after it, and how often.
    for (plan, (forger, end), others, times) in [
        (empty_read, (1, 110_500), [0, 2], 1),
        (false_claims, (2, 0), [0, 1], 2),
    ] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(outcome.stats.healed_ms, 0);
        for node in others {
            let notices = outcome.record.notices.iter();
            let reads = notices.filter(|(at, n, notice)| match notice {
                Notice::Deep { asked_by, .. } => {
                    (*n, asked_by >> forger & 1) == (node, 1) && *at > end
                }
                _ => false,
            });
            assert!(reads.count() >= times, "n{node} did not read for n{forger}");
        }
    }
}

// REQ: OA-NOD-023
#[test]
fn a_node_tells_a_member_that_waits_how_long_again_and_again_and_only_while_its_log_is_shut() {
    // Derivation: member 1's question opens the log at the first tick (0) and the read brings nothing, so at
    // 60, when the log is shut, its wait of 80 ticks begins, to 140. It is told that then and in every
    // 10th tick after, always the same end. At 100 member 2 opens the log, to 160: member 1 may be
    // served now, and is told nothing.
    let mut node = Node::alone();
    node.asks(1, 20);
    let mut told: Vec<(u64, u64)> = Vec::new();
    for t in 0..150 {
        if t == 100 {
            node.asks(2, 0);
        }
        node.did.clear();
        node.give(Event::Tick);
        told.extend(node.did.iter().filter_map(|a| match a {
            Action::Send {
                to: 1,
                message: Message::LogWait { ticks },
            } => Some((t, *ticks)),
            _ => None,
        }));
    }
    assert_eq!(told.first(), Some(&(60, 80)));
    assert!(told.iter().all(|(t, ticks)| t + ticks == 140), "{told:?}");
    assert!(told.windows(2).all(|w| w[1].0 <= w[0].0 + 10), "{told:?}");
    let last = told.last().unwrap().0;
    assert!((90..=100).contains(&last), "{told:?}");
}

// REQ: OA-NOD-023
#[test]
fn a_told_end_of_a_wait_moves_the_own_end_only_when_it_is_more_than_two_ticks_later() {
    // Derivation: told a wait of 30 ticks by member 1, the node reads for it at the 30th tick (29). Two nodes
    // tell each other the end again and again, each as its own ticks count it: an end told every
    // tick that lies 2 later leaves the read there, and one that lies 3 later moves it by 3.
    for (later, read_at) in [(2, 29), (3, 32)] {
        let mut node = Node::alone();
        let told = |ticks| Event::Message {
            from: 1,
            message: Message::LogWait { ticks },
        };
        node.give(told(30));
        let opened = (0..60).find(|t| {
            node.give(told((30 + later) - *t));
            node.asks(1, 20);
            node.give(Event::Tick);
            node.sessions() == 1
        });
        assert_eq!(opened, Some(read_at), "{later} later");
    }
}

// REQ: OA-NOD-023
#[test]
fn healthy_nodes_read_their_logs_together_when_the_message_that_told_a_wait_was_lost() {
    // Derivation: in the first two plans a node told another its wait once, in a cut-off, so the
    // other read alone, its wait doubled, and they were apart until 350 s. Told again every 10 ticks
    // they read together and agree in the run. In the third a member that floods goes on splitting new
    // windows, and nodes that read apart publish no checkpoint that is the same by the time of (i).
    let mut flooded = Plan::generate(35_708_088).without(&[0, 2, 6, 7, 9, 12, 13, 14]);
    flooded.seed = 35_708_466;
    flooded.faults.push(Fault::Flood {
        node: 1,
        from: 60_000,
        to: WHOLE_RUN,
    });
    for plan in [
        Plan::generate(34_012_459).without(&[3, 7]),
        Plan::generate(37_510_297).without(&[0, 1, 4, 5, 6]),
        flooded,
    ] {
        let outcome = run_plan(&plan, Bugs::none()).unwrap();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(outcome.stats.healed_ms, 0);
    }
}

// REQ: OA-NOD-037
#[test]
fn a_replay_does_not_wait_for_a_block_it_has_passed() {
    // Derivation: a session holds blocks 0, 1 and 2 (2 windows each). Member 1 gives a summary with a report
    // of its own for the first window of all, where the replay then begins, whatever snapshots are kept.
    // A bit flipped in the reports of the second: the replay stands at it, and the node reads block 0 again
    // from a slow disk. The replay asks for the block only then, so it waits for that read. Member 1
    // gives those reports, and the replay goes on through blocks 1 and 2, which the session holds, with
    // the read still on its way. It holds and awaits two blocks at most then, the one it stands in and
    // the next, as check (p) asks.
    let mut node = Node::alone();
    let window = SCENARIO.first_window();
    let of = |window: u64| {
        let mut own = node.did.iter().filter_map(|a| match a {
            Action::Send {
                message:
                    Message::Summary {
                        member: 0, summary, ..
                    },
                ..
            } if summary.window == window => Some(summary.leaves.clone()),
            _ => None,
        });
        own.next().unwrap()
    };
    let (before, leaves) = (of(window).len() as u64, of(window + 1));
    for block in 0..3 {
        node.asks(1, block);
    }
    node.did.clear();
    node.give(Event::Tick);
    assert_eq!(node.sessions(), 1);
    let from_1 = |message| Event::Message { from: 1, message };
    node.give(from_1(Message::Request {
        window: window + 1,
        leaves,
    }));
    let reports = node.did.iter().find_map(|a| match a {
        Action::Send {
            to: 1,
            message: m @ Message::Report { .. },
        } => Some(m.clone()),
        _ => None,
    });
    let reports = reports.unwrap();
    // The copies in memory are in the order of their windows: those of `window` come first.
    assert!(node.m.corrupt_cache(before));
    node.slow = node.m.log_ranges(window);
    let item = SCENARIO.fabricated(window, 0, false).unwrap();
    let summary = summary_of(window, vec![item.leaf]);
    let tag = node.auth.sign(1, &summary_bytes(&summary));
    node.give(from_1(Message::Summary {
        member: 1,
        summary,
        tag,
    }));
    let items = vec![item];
    node.give(from_1(Message::Report { window, items }));
    let mut most = 0;
    for _ in 0..50 {
        node.give(Event::Tick);
        if !node.owed.is_empty() {
            node.give(from_1(reports.clone()));
        }
        most = most.max(node.m.log_held().1);
    }
    assert!(!node.owed.is_empty(), "the block was not read again");
    assert_eq!(node.m.revisions(), 1, "the replay did not end");
    let bound = REPLAY_BLOCKS * node.m.log_block_bytes_max();
    assert!(most > 0 && most as u64 <= bound, "{most} bytes of {bound}");
}
