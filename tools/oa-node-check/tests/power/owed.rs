//! What a node owes its peers an audit of, and what it says of its comparison with them.

use super::*;

/// The last thing a node said of how its comparison stands.
pub(super) fn standing(notices: &[Notice]) -> Option<Notice> {
    notices
        .iter()
        .rfind(|n| {
            matches!(
                n,
                Notice::Owed { .. }
                    | Notice::CaughtUp
                    | Notice::CatchingUp { .. }
                    | Notice::Stopped { .. }
            )
        })
        .cloned()
}

/// What `peer` says of a window in which it took in no report.
fn no_reports(peer: usize, window: u64) -> Event<<ToyEngine as Engine>::Input, ToyItem> {
    let summary = summary_of(window, Vec::new());
    let tag = authority().sign(peer, &summary_bytes(&summary));
    Event::Message {
        from: peer,
        message: Message::Summary {
            member: peer,
            summary,
            tag,
            reply: false,
        },
    }
}

/// A network of three as node 0 sees it: the node, which keeps 6 windows (30 s), and a twin that is
/// always on mains and whose checkpoints peers 1 and 2 give as their own as it makes them.
pub(super) struct Three {
    pub(super) node: Rig,
    twin: Rig,
    cutoff: u64,
    /// The next window of the twin the peers have not given yet.
    next: u64,
    /// The windows each peer gave the node and the node held.
    held: [std::collections::BTreeSet<u64>; 3],
    /// Whether the peers give reports, none in each window, and those whose reports reach the node.
    /// The twin has them all.
    reports: Option<Vec<usize>>,
}

impl Three {
    pub(super) fn new() -> Self {
        Self::keeping(6)
    }

    fn keeping(keep: u64) -> Self {
        Self {
            node: Rig::keeping(0, 3, keep),
            twin: Rig::keeping(0, 3, keep),
            cutoff: 0,
            next: SCENARIO.first_window(),
            held: Default::default(),
            reports: None,
        }
    }

    /// The peers give the reports of the windows a node is at and the three after: to the twin, and
    /// to the node those of the peers that reach it.
    fn tell(&mut self) {
        let Some(reach) = self.reports.clone() else {
            return;
        };
        let end = self.twin.m.next_window() + 4;
        for (rig, peers) in [(&mut self.twin, vec![1, 2]), (&mut self.node, reach)] {
            for window in rig.m.next_window()..end {
                for peer in &peers {
                    if !rig.m.holds_summary(*peer, window) {
                        rig.go(no_reports(*peer, window));
                    }
                }
            }
        }
    }

    /// Runs to a cutoff. Each second the node is told of a late frame if `late`, and each peer of
    /// `speak` gives it the checkpoints of the windows the twin adopted.
    pub(super) fn run(&mut self, to: u64, speak: &[usize], late: bool) {
        while self.cutoff < to {
            self.tell();
            self.node.feed(self.cutoff);
            if late {
                self.node.go(Event::LateFrame);
            }
            self.node.tick();
            self.twin.second(self.cutoff);
            self.cutoff += 1;
            while self.next < self.twin.m.next_window() {
                for peer in speak {
                    self.give(*peer, self.next);
                }
                self.next += 1;
            }
        }
    }

    fn give(&mut self, peer: usize, window: u64) {
        let twin = &self.twin.m;
        let mut body = twin
            .own_checkpoint(LaneKind::Compare, window)
            .unwrap()
            .clone();
        body.origin = format!("n{peer}");
        let through = window - SCENARIO.first_window() + 1;
        let cover = twin.cover().prefix(through);
        let tag = authority().sign(peer, &claim_bytes(LaneKind::Compare, &body, &cover));
        self.node.go(Event::Message {
            from: peer,
            message: Message::Checkpoint {
                lane: LaneKind::Compare,
                body: body.clone(),
                cover,
                tag,
                reply: false,
            },
        });
        if self.node.m.claim_held(peer, LaneKind::Compare, &body) {
            self.held[peer].insert(window);
        }
    }

    /// The first window the node adopted that it does not hold a checkpoint of `peer` for, and
    /// whether that window has left its memory.
    fn first_not_held(&self, peer: usize) -> Option<(u64, bool)> {
        let next = self.node.m.next_window();
        (SCENARIO.first_window()..next)
            .find(|w| !self.held[peer].contains(w))
            .map(|w| (w, w + 6 < next))
    }
}

/// The records of the log of what is owed an audit: whether windows are skipped, and for each
/// peer the first window owed.
pub(super) fn records_owed(log: &[u8]) -> Vec<(bool, Vec<(u8, u64)>)> {
    frames_tagged(log, TAG_UNAUDITED)
        .iter()
        .map(|payload| {
            let owed = payload[11..]
                .chunks(9)
                .map(|c| (c[0], u64::from_le_bytes(c[1..].try_into().unwrap())))
                .collect::<Vec<_>>();
            assert_eq!(owed.len(), usize::from(payload[10]));
            (payload[1] != 0, owed)
        })
        .collect()
}

// REQ: OA-NOD-059
#[test]
fn a_window_that_leaves_memory_not_compared_with_a_peer_is_owed_whatever_made_it_so() {
    // Derivation: peer 2 speaks all the time the node can hear it, and what keeps peer 1's
    // checkpoints from the node differs: (a) it falls silent 20 s before a loss of 10 s or of 60 s,
    // less than the node remembers, and speaks again after; (b) late frames hold the lane for 150 s, 30
    // windows, and of those the peers are at by then the node takes none (`next + 14` for 6 windows
    // kept); (c) nothing is lost but it is silent for 45 s on mains. After it 100 s pass, so that
    // what was in memory has left it. In each case the node owes peer 1 an audit from 2 windows
    // (`AUDIT_SLACK_WINDOWS`) before the first it holds no checkpoint of, and the log says the
    // same; and peer 2 one only where the node could not hear it either.
    for case in ["short loss", "long loss", "late frames", "silence"] {
        let mut three = Three::new();
        three.run(50, &[1, 2], false);
        match case {
            "short loss" | "long loss" => {
                three.run(70, &[2], false);
                three.node.battery();
                let back = if case == "short loss" { 80 } else { 130 };
                three.run(back, &[], false);
                three.node.mains();
            }
            "late frames" => three.run(200, &[1, 2], true),
            _ => three.run(95, &[2], false),
        }
        three.run(three.cutoff + 100, &[1, 2], false);
        let owed = three.node.m.unaudited();
        for peer in [1, 2] {
            let (missed, left) = three.first_not_held(peer).unwrap_or((u64::MAX, false));
            if !left {
                assert_eq!(owed.get(&peer), None, "{case}: n{peer}");
                continue;
            }
            assert_eq!(owed.get(&peer), Some(&(missed - 2)), "{case}: n{peer}");
        }
        assert!(owed.contains_key(&1), "{case}");
        assert_eq!(owed.contains_key(&2), case != "silence", "{case}");
        let logged = records_owed(&three.node.log).pop().unwrap();
        let want: Vec<(u8, u64)> = owed
            .iter()
            .map(|(p, w)| (u8::try_from(*p).unwrap(), *w))
            .collect();
        assert_eq!(logged, (false, want), "{case}");
        let back = three.node.again();
        assert_eq!(back.m.unaudited(), owed, "{case}: started again");
    }
}

// REQ: OA-NOD-041
#[test]
fn a_silence_longer_than_memory_and_a_restart_are_asked_about_though_nothing_is_owed() {
    // Derivation: the node keeps 6 windows, 30 s. Peer 1 is silent for 18 s or for 34 s and then gives
    // what it had not, all of it in memory still, or the node is started again: nothing is owed, no
    // word is said of it, and once the block of the window it was at has left memory the node asks
    // peer 1 for its digests, after the longer silence and the restart only. Peer 2 always speaks,
    // and is asked after the restart only.
    for (case, asked) in [
        ("short", vec![]),
        ("long", vec![1]),
        ("restart", vec![1, 2]),
    ] {
        let mut three = Three::new();
        three.run(50, &[1, 2], false);
        match case {
            "restart" => three.node = three.node.again(),
            _ => {
                three.run(if case == "short" { 66 } else { 82 }, &[2], false);
                for window in SCENARIO.first_window()..three.next {
                    if !three.held[1].contains(&window) {
                        three.give(1, window);
                    }
                }
            }
        }
        three.node.all.clear();
        three.run(three.cutoff + 60, &[1, 2], false);
        assert!(three.node.m.unaudited().is_empty(), "{case}");
        let notices = three.node.notices();
        assert!(
            !notices.iter().any(|n| matches!(n, Notice::Owed { .. })),
            "{case}: {notices:?}"
        );
        let peers: std::collections::BTreeSet<usize> = three
            .node
            .all
            .iter()
            .filter_map(|a| match a {
                Action::Send {
                    to,
                    message: Message::DigestAsk { .. },
                } => Some(*to),
                _ => None,
            })
            .collect();
        assert_eq!(peers.into_iter().collect::<Vec<_>>(), asked, "{case}");
    }
}

// REQ: OA-NOD-059
#[test]
fn a_node_stopped_before_it_logged_what_left_its_memory_works_it_out_from_its_log_again() {
    // Derivation: peer 1 is silent from cutoff 50 on, and peer 2 from the first record of what is
    // owed on. The log is cut just before the first record, and just before the one that adds peer
    // 2, as a crash that took the unsynced tail would leave it. Started from it the node owes the
    // same audits as the node that wrote the record: the last record left, if one is, says up to
    // where it had decided, and it decides the windows after that again.
    let mut three = Three::new();
    three.run(50, &[1, 2], false);
    for (records, speak) in [(1, &[2][..]), (2, &[][..])] {
        let (cut, marks) = loop {
            let before = (three.node.log.len(), three.node.marks.clone());
            three.run(three.cutoff + 1, speak, false);
            assert!(three.cutoff < 300, "record {records} is not written");
            if records_owed(&three.node.log).len() == records {
                break before;
            }
        };
        let owed = three.node.m.unaudited();
        assert_eq!(owed.len(), records);
        let mut torn = three.node.again();
        torn.log = three.node.log[..cut].to_vec();
        torn.marks = marks;
        assert_eq!(records_owed(&torn.log).len(), records - 1);
        let mut back = torn.again();
        for _ in 0..16 {
            back.tick();
        }
        let again = back.m.unaudited();
        for (peer, from) in owed {
            assert_eq!(again.get(&peer), Some(&from), "n{peer} of {records}");
        }
    }
}

/// How peer 1 answers what an audit asks of the digests of some blocks: with the node's own, so that
/// nothing differs, but for this.
#[derive(Clone, Copy, Debug)]
enum Digests {
    /// Its claims differ in this block, and take more bytes than it answers with.
    TooLarge(u64),
    /// The answer begins this many blocks later than asked, at the end of the question at the latest,
    /// where it holds none.
    Later(u64),
}

impl Three {
    /// Runs to a cutoff with both peers speaking, and answers for peer 1 what the node's audits
    /// ask. Returns the blocks whose claims it was asked for.
    fn audited(&mut self, to: u64, digests: Digests) -> Vec<u64> {
        let mut asked = Vec::new();
        let mut at = self.node.all.len();
        while self.cutoff < to {
            self.run(self.cutoff + 1, &[1, 2], false);
            while at < self.node.all.len() {
                let reply = match &self.node.all[at] {
                    Action::Send {
                        to: 1,
                        message: Message::DigestAsk { first, count },
                    } => {
                        let end = *first + u64::from(*count);
                        let first = match digests {
                            Digests::TooLarge(_) => *first,
                            Digests::Later(blocks) => (*first + blocks).min(end),
                        };
                        let entries = (first..end).map(|block| {
                            let mut digest = self.node.m.digest_of(block).unwrap();
                            let large = matches!(digests, Digests::TooLarge(b) if b == block);
                            digest.claims[0] ^= u8::from(large);
                            digest
                        });
                        Some(Message::Digests {
                            first,
                            entries: entries.collect(),
                        })
                    }
                    Action::Send {
                        to: 1,
                        message: Message::ClaimsAsk { block },
                    } => {
                        asked.push(*block);
                        Some(Message::ClaimsTooLarge { block: *block })
                    }
                    _ => None,
                };
                if let Some(message) = reply {
                    self.node.go(Event::Message { from: 1, message });
                }
                at += 1;
            }
        }
        asked
    }
}

// REQ: OA-NOD-059
#[test]
fn a_block_passed_over_stays_owed_when_the_rest_is_covered() {
    // Derivation: blocks of 6 windows. Peer 1 is silent from cutoff 50 to 150, so it is owed, and
    // then speaks for 60 s, so that nothing more is owed. Then it answers what it is asked, but for
    // the second block owed, which it says is too large. The audits cover every other block, and that
    // one stays owed from its first window, in the log too.
    let first = SCENARIO.first_window();
    let mut three = Three::new();
    three.run(50, &[1, 2], false);
    three.run(150, &[2], false);
    three.run(210, &[1, 2], false);
    let (from, to, _) = three.node.m.unaudited_with(1).unwrap();
    let block = (from - first) / 6 + 1;
    let window = first + block * 6;
    assert!(window + 6 < to);
    assert_eq!(three.audited(500, Digests::TooLarge(block)), [block]);
    let (left, to, next) = three.node.m.unaudited_with(1).unwrap();
    assert_eq!(left, window);
    assert!(first + next * 6 >= to, "all but the block is covered");
    let logged = records_owed(&three.node.log).pop().unwrap();
    assert_eq!(logged.1, [(1, window)]);
}

// REQ: OA-NOD-059
#[test]
fn an_answer_that_begins_later_than_asked_leaves_every_block_before_it_owed() {
    // Derivation: as above, and the node is started again 30 s before the silence. It asks peer 1 from
    // the block it restarted in on, which was compared and is not owed. The answers of peer 1 begin 2 or
    // 3 blocks later than asked, or hold nothing and begin after the last block asked. Of what they
    // skip every block that was owed is owed still, not the first of them alone, and no other is; the
    // first window owed stays where it was, in the record and in the log.
    for later in [2, 3, u64::from(u32::MAX)] {
        let mut three = Three::new();
        three.run(50, &[1, 2], false);
        three.node = three.node.again();
        three.run(80, &[1, 2], false);
        three.run(180, &[2], false);
        three.run(240, &[1, 2], false);
        let owed = three.node.m.unaudited();
        let from = owed.get(&1).copied().unwrap();
        let blocks = three.node.m.unaudited_blocks(1);
        let before = three.node.all.len();
        three.audited(500, Digests::Later(later));
        let asked = three.node.all[before..].iter().find_map(|a| match a {
            Action::Send {
                to: 1,
                message: Message::DigestAsk { first, .. },
            } => Some(*first),
            _ => None,
        });
        let answered = asked.expect("peer 1 is asked") + later;
        let left: Vec<u64> = blocks.into_iter().filter(|b| *b < answered).collect();
        assert!(!left.is_empty(), "{later} blocks after {asked:?}");
        let still: Vec<u64> = three.node.m.unaudited_blocks(1).into_iter().collect();
        assert_eq!(still, left, "{later} blocks later");
        assert_eq!(three.node.m.unaudited(), owed, "{later} blocks later");
        let logged = records_owed(&three.node.log).pop().unwrap();
        assert_eq!(logged.1, [(1, from)], "{later} blocks later");
    }
}

// REQ: OA-NOD-059
#[test]
fn an_audit_waits_until_the_windows_skipped_are_adopted() {
    // Derivation: peer 1 is silent for 100 s, so blocks that left memory are owed, and then power is
    // lost for 100 s, 20 windows, which the return adopts at 2 a tick. Peer 1 is heard at every tick
    // from the return on. The node asks it for no digests before the last skipped window is
    // adopted, and does within 20 ticks after.
    let mut three = Three::new();
    three.run(50, &[1, 2], false);
    three.run(150, &[2], false);
    assert!(three.node.m.unaudited_with(1).is_some());
    three.node.battery();
    three.run(250, &[], false);
    three.node.mains();
    three.node.all.clear();
    let last = three.twin.m.next_window();
    let (mut before, mut after) = (0, 0);
    let mut asked = false;
    while !asked && after < 20 {
        three.node.go(Event::Message {
            from: 1,
            message: Message::Probe {
                windows: Vec::new(),
            },
        });
        if three.node.m.next_window() < last {
            before += 1;
        } else {
            after += 1;
        }
        let acts = three.node.tick();
        asked = acts.iter().any(|a| {
            matches!(
                a,
                Action::Send {
                    to: 1,
                    message: Message::DigestAsk { .. }
                }
            )
        });
        assert!(!asked || three.node.m.next_window() >= last, "at {before}");
    }
    assert!(before >= 5 && asked, "{before} {after}");
}

/// The records of the log of what was never compared and is owed no more: the peer, why, the first
/// window and the one after the last.
fn records_never(log: &[u8]) -> Vec<(u8, u8, u64, u64)> {
    let word = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
    frames_tagged(log, TAG_NEVER)
        .iter()
        .map(|p| (p[1], p[2], word(&p[3..11]), word(&p[11..])))
        .collect()
}

/// What a node said was never compared with a peer: the peer, why, the first window and the last.
fn never_compared(node: &Rig) -> Vec<(usize, Never, u64, u64)> {
    node.notices()
        .into_iter()
        .filter_map(|n| match n {
            Notice::NeverCompared {
                peer,
                from,
                to,
                why,
            } => Some((peer, why, from, to)),
            _ => None,
        })
        .collect()
}

// REQ: OA-NOD-059
#[test]
fn what_is_owed_with_a_member_removed_is_closed_with_that_reason_and_holds_nothing_back() {
    // Derivation: peer 1 falls silent after cutoff 50 and is removed from window 20 (from the first)
    // on. While windows before that are in memory or to come the debt stands; once the last has left
    // memory (6 windows, dropped every 16 ticks) it is closed: said once, in the log once with the
    // first window owed and window 20, and owed no more, there or in a node started again. Peer 2
    // gives all, and nothing is ever owed or closed with it.
    let first = SCENARIO.first_window();
    let mut three = Three::new();
    three.run(50, &[1, 2], false);
    three.node.revoked = vec![(1, first + 20)];
    three.node.go(Event::Revoke {
        member: 1,
        effective_window: first + 20,
    });
    let mut owed = None;
    while three.node.m.next_window() < first + 26 {
        three.run(three.cutoff + 1, &[2], false);
        owed = three.node.m.unaudited().get(&1).copied().or(owed);
        assert!(three.node.m.next_window() >= first + 26 || never_compared(&three.node).is_empty());
    }
    let from = owed.expect("owed while it could be paid");
    three.run(three.cutoff + 30, &[2], false);
    assert!(three.node.m.unaudited().is_empty());
    assert_eq!(
        never_compared(&three.node),
        [(1, Never::Removed, from, first + 19)]
    );
    assert_eq!(records_never(&three.node.log), [(1, 0, from, first + 20)]);
    assert_eq!(records_owed(&three.node.log).pop(), Some((false, vec![])));
    let back = three.node.again();
    assert!(back.m.unaudited().is_empty() && never_compared(&back).is_empty());
}

// REQ: OA-NOD-059
#[test]
fn what_is_owed_for_longer_than_digests_are_kept_is_closed_once_and_a_day_at_a_time_if_it_goes_on()
{
    // Derivation: a node that keeps 1 window, so blocks of 1, and digests of 1,890 blocks
    // (`DIGEST_KEEP_BLOCKS`), as the toy's record is full after about 4,300 windows. No peer gives
    // reports, and a node that keeps 1 window waits for them (`ABSENT_NS`, 10 s) one window after
    // the other, so it adopts one in 10 s. Peer 1 is silent for 100 s and then gives every checkpoint, but answers no
    // audit: its debt is closed when the last block of it is older than the digests kept, and not
    // before, from the first window owed to the last. Peer 2 is silent from the same moment for good:
    // its debt has no end, and what is too old of it is closed a day (`AUDIT_BLOCKS`, 270 blocks) at
    // a time, each time from where the last ended, and the rest stays owed.
    let first = SCENARIO.first_window();
    let (size, day) = (1, AUDIT_BLOCKS);
    let mut three = Three::keeping(size);
    three.run(50, &[1, 2], false);
    three.run(150, &[], false);
    three.run(200, &[1], false);
    let (from, to, _) = three.node.m.unaudited_with(1).unwrap();
    let from_2 = three.node.m.unaudited()[&2];
    let oldest = |three: &Three| {
        first
            + three
                .node
                .m
                .digested_blocks()
                .saturating_sub(DIGEST_KEEP_BLOCKS)
                * size
    };
    while oldest(&three) < to {
        assert!(never_compared(&three.node).is_empty());
        assert_eq!(three.node.m.unaudited()[&1], from);
        three.node.all.clear();
        three.run(three.cutoff + 1, &[1], false);
    }
    assert_eq!(never_compared(&three.node), [(1, Never::Old, from, to - 1)]);
    assert_eq!(records_never(&three.node.log), [(1, 1, from, to)]);
    assert_eq!(three.node.m.unaudited().keys().collect::<Vec<_>>(), [&2]);
    three.node.all.clear();
    three.run(three.cutoff + 2 * 10 * day + 300, &[1], false);
    let said = never_compared(&three.node);
    assert_eq!(three.node.m.phase(), Phase::Trusted);
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!((said[0].0, said[0].1, said[0].2), (2, Never::Old, from_2));
    assert_eq!(
        said[1].2,
        said[0].3 + 1,
        "each goes on where the last ended"
    );
    for (.., from, to) in &said {
        assert!((day..day + 16).contains(&(to + 1 - from)), "{said:?}");
    }
    assert_eq!(three.node.m.unaudited()[&2], said[1].3 + 1);
    let back = three.node.again();
    assert_eq!(back.m.unaudited(), three.node.m.unaudited());
}

// REQ: OA-NOD-057
#[test]
fn a_node_says_it_caught_up_only_when_every_peer_was_heard_and_nothing_is_owed() {
    // Derivation: battery for 25 s, 5 windows, of which the newest 3 may still wait for the peers'
    // checkpoints and the others may not; and the peers' reports reach the node, those of the loss too, as
    // far as it hears them. (a) Both peers give their checkpoints of all windows, those of
    // the loss as well, after the return: the node says it caught up, and not before they are in.
    // (b) Peer 1 is not heard after the return: the node never says so; it says, once, that peer 1
    // is missing, and once what has left memory by then is owed that too. (c) Neither peer is.
    for speak in [&[1, 2][..], &[2][..], &[][..]] {
        let mut three = Three::new();
        three.reports = Some(vec![1, 2]);
        three.run(50, &[1, 2], false);
        three.node.battery();
        three.run(75, &[], false);
        three.node.mains();
        three.reports = Some(speak.to_vec());
        three.tell();
        let said = three.node.all.len();
        let lost: Vec<u64> = (SCENARIO.first_window()..three.next).collect();
        for _ in 0..12 {
            three.node.tick();
        }
        assert!(
            !three.node.notices().contains(&Notice::CaughtUp),
            "{speak:?}: what was skipped is not compared yet"
        );
        for peer in speak {
            for window in lost.iter().rev().take(6) {
                three.give(*peer, *window);
            }
        }
        three.run(150, speak, false);
        let after: Vec<Notice> = three.node.all[said..]
            .iter()
            .filter_map(|a| match a {
                Action::Publish(n @ (Notice::CaughtUp | Notice::Owed { .. })) => Some(n.clone()),
                _ => None,
            })
            .collect();
        let gone: Vec<usize> = [1, 2].into_iter().filter(|p| !speak.contains(p)).collect();
        if gone.is_empty() {
            assert_eq!(after.last(), Some(&Notice::CaughtUp), "{after:?}");
            continue;
        }
        assert!(!after.contains(&Notice::CaughtUp), "{speak:?}: {after:?}");
        assert!(
            after.len() <= 1 + 2 * gone.len(),
            "said once each change: {after:?}"
        );
        let Some(Notice::Owed {
            missing,
            audits,
            apart,
        }) = after.last()
        else {
            panic!("{after:?}");
        };
        assert_eq!(missing, &gone);
        assert_eq!(audits.iter().map(|a| a.peer).collect::<Vec<_>>(), gone);
        assert!(apart.is_empty(), "said when nothing else is open");
    }
}

/// What a node said of its comparison since its action `said`.
fn comparison_since(node: &Rig, said: usize) -> Vec<Notice> {
    node.all[said..]
        .iter()
        .filter_map(|a| match a {
            Action::Publish(n @ (Notice::CaughtUp | Notice::Owed { .. })) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

// REQ: OA-NOD-057
#[test]
fn a_node_that_adopted_windows_without_a_peer_s_reports_has_not_caught_up_and_says_so() {
    // Derivation: a node that keeps 20 windows, 100 s, is on battery for 25 s. After it both peers are
    // heard and give their checkpoint of every window, those of the loss too, made of the reports
    // of all three; the reports of peer 1 do not reach the node, which adopts the windows without them.
    // It holds each checkpoint, none is of the reports of its own, and nothing is owed: it does not
    // say that it caught up, and from `SILENT_TICKS` (30) after on it says once that it is not on the
    // same reports as both, from the first window it has none of peer 1 for (those given ahead of their
    // windows before the loss are in). When the reports come,
    // all in memory still, it takes them in, makes its checkpoints again and says that it caught up.
    let mut three = Three::keeping(20);
    three.reports = Some(vec![1, 2]);
    three.run(50, &[1, 2], false);
    let first_lost = three.node.m.next_window();
    three.node.battery();
    three.run(75, &[], false);
    three.node.mains();
    three.reports = Some(vec![2]);
    three.tell();
    three.node.go(Event::Message {
        from: 1,
        message: Message::Probe {
            windows: Vec::new(),
        },
    });
    let said = three.node.all.len();
    let lost: Vec<u64> = (SCENARIO.first_window()..three.next).collect();
    for _ in 0..12 {
        three.node.tick();
    }
    for peer in [1, 2] {
        for window in &lost {
            three.give(peer, *window);
        }
    }
    three.run(90, &[1, 2], false);
    assert_eq!(comparison_since(&three.node, said), [], "not yet");
    let lacks = (first_lost..)
        .find(|w| !three.node.m.holds_summary(1, *w))
        .unwrap();
    assert!(lacks < *lost.last().unwrap(), "{lacks}: {lost:?}");
    three.run(140, &[1, 2], false);
    assert!(three.node.m.unaudited().is_empty());
    let after = comparison_since(&three.node, said);
    let [Notice::Owed {
        missing,
        audits,
        apart,
    }] = &after[..]
    else {
        panic!("{after:?}");
    };
    assert!(missing.is_empty() && audits.is_empty(), "{after:?}");
    assert_eq!(apart, &[(1, lacks), (2, lacks)], "{after:?}");
    for window in first_lost - 1..three.node.m.next_window() {
        if !three.node.m.holds_summary(1, window) {
            three.node.go(no_reports(1, window));
        }
    }
    three.reports = Some(vec![1, 2]);
    three.run(180, &[1, 2], false);
    let after = comparison_since(&three.node, said);
    assert_eq!(after.last(), Some(&Notice::CaughtUp), "{after:?}");
}
