//! An audit that ends partway, passes over a block or finds nothing, and what stays owed.

use super::*;

/// The first ask for digests the node makes in the ticks that follow (its reads served).
pub(super) fn digest_ask(m: &mut M, disk: &mut Disk) -> Message<ToyItem> {
    for _ in 0..6 {
        let actions = tick_read(m, disk);
        if let Some(q) = audit_messages(&actions)
            .into_iter()
            .find(|q| matches!(q, Message::DigestAsk { .. }))
        {
            return q;
        }
    }
    panic!("no ask for digests");
}

// REQ: OA-NOD-041
#[test]
fn an_audit_whose_peer_stops_partway_ends_with_the_blocks_it_answered_and_the_next_goes_on() {
    // Derivation: as below, but peer 1 says its claims differ in blocks 5 and 7. It gives heads for
    // `answered` of the two (none in them, so nothing contradicts) and then nothing, as a peer whose
    // bucket of answered bytes is empty. With block 5 answered the audit ends, 10 ticks
    // (`SEARCH_STEP_TICKS`) after that answer and 3 to settle, with the blocks before 7, peer 1 is not
    // made to wait, and the next ask is from block 7. With none answered nothing is covered: no audit
    // ends, the next ask would be from the first block, and the peer waits.
    for answered in [1, 0] {
        let (mut m, mut disk, _, _) = lone_after_silence(10);
        let probe = Message::Probe {
            windows: Vec::new(),
        };
        deliver(&mut m, &mut disk, 1, probe);
        let ask = digest_ask(&mut m, &mut disk);
        let Message::DigestAsk { first, .. } = ask else {
            panic!("not a question about digests: {ask:?}");
        };
        let mut reply = digests_apart(&m, &ask, 5, false);
        let Message::Digests { entries, .. } = &mut reply else {
            panic!("no digests");
        };
        entries[usize::try_from(7 - first).unwrap()].claims[0] ^= 1;
        let mut all = deliver(&mut m, &mut disk, 1, reply);
        let read = serve(&mut m, &disk, &all);
        all.extend(settle(&mut m, &mut disk, read));
        if answered == 1 {
            let heads = Message::ClaimHeads {
                block: 5,
                entries: Vec::new(),
            };
            all.extend(deliver(&mut m, &mut disk, 1, heads));
        }
        for _ in 0..14 {
            all.extend(tick_read(&mut m, &mut disk));
        }
        let ended: Vec<_> = all
            .iter()
            .filter_map(|a| match a {
                Action::Publish(Notice::Audit {
                    peer,
                    first,
                    end,
                    claims,
                    ..
                }) => Some((*peer, *first, *end, *claims)),
                _ => None,
            })
            .collect();
        let next = m.unaudited_with(1).expect("the rest is not compared yet").2;
        if answered == 1 {
            assert_eq!((ended, next), (vec![(1, first, 7, 1)], 7));
            assert_eq!(m.audit_waits_until(1), None);
        } else {
            assert_eq!((ended, next), (Vec::new(), first));
            assert!(m.audit_waits_until(1).is_some());
        }
    }
}

/// Goes on with the audits of a node alone after a silence (`lone_after_silence`) until `over` says so
/// or for `ticks`: peer 1 is heard every tick, and what it answers to each message is what `reply`
/// gives. Returns the node, what it did and the ticks that took.
fn audits_answered(
    ticks: u64,
    over: impl Fn(&M, &[Act]) -> bool,
    reply: impl Fn(&M, &Message<ToyItem>) -> Option<Message<ToyItem>>,
) -> (M, Disk, Vec<Act>, u64) {
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    let (mut all, mut at) = (Vec::new(), 0);
    while at < ticks && !(at > 0 && over(&m, &all)) {
        at += 1;
        let probe = Message::Probe {
            windows: Vec::new(),
        };
        let mut actions = deliver(&mut m, &mut disk, 1, probe);
        actions.extend(tick_read(&mut m, &mut disk));
        while !actions.is_empty() {
            all.extend(actions.clone());
            let mut next = Vec::new();
            for action in &actions {
                let Action::Send { to: 1, message } = action else {
                    continue;
                };
                if let Some(reply) = reply(&m, message) {
                    let done = deliver(&mut m, &mut disk, 1, reply);
                    let read = serve(&mut m, &disk, &done);
                    next.extend(done);
                    next.extend(settle(&mut m, &mut disk, read));
                }
            }
            actions = next;
        }
    }
    (m, disk, all, at)
}

/// Goes on with an audit whose peer 1 says its claims differ in blocks 5 and 7, answers for no claims
/// of block 5 (`too_large`: it says why) and gives heads for block 7 with none in them, and is
/// heard every tick, until the audits have covered every block or for `ticks`. Returns the node,
/// what it did and the ticks that took.
fn audit_with_a_block_not_answered(too_large: bool, ticks: u64) -> (M, Disk, Vec<Act>, u64) {
    let over = |m: &M, _: &[Act]| m.auditing().is_none() && m.unaudited_with(1).unwrap().2 > 7;
    audits_answered(ticks, over, |m, message| match message {
        q @ Message::DigestAsk { first, .. } => {
            let mut reply = digests_apart(m, q, 5, false);
            if let Message::Digests { entries, .. } = &mut reply {
                let seven = usize::try_from(7 - *first.min(&7)).unwrap();
                if let Some(d) = entries.get_mut(seven).filter(|_| *first <= 7) {
                    d.claims[0] ^= 1;
                }
            }
            Some(reply)
        }
        Message::ClaimsAsk { block: 5 } => {
            too_large.then_some(Message::ClaimsTooLarge { block: 5 })
        }
        Message::ClaimsAsk { block } => Some(Message::ClaimHeads {
            block: *block,
            entries: Vec::new(),
        }),
        other => answer(m, &Peer::SameEverywhere, other),
    })
}

/// The audits that ended among the actions: the first block, the one after the last.
fn audits_ended(actions: &[Act]) -> Vec<(u64, u64)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Audit { first, end, .. }) => Some((*first, *end)),
            _ => None,
        })
        .collect()
}

// REQ: OA-NOD-059
#[test]
fn a_block_passed_over_past_the_end_of_an_audit_does_not_move_what_is_owed_to_it() {
    // Derivation: blocks of 2 windows, 14 of them owed. Peer 1 gives the digests of the first 2 blocks
    // asked only, so that the audit ends there, and the inputs of those after are asked for window
    // by window. It answers for windows of blocks 2 and 3 and for none of block 4 on. After
    // waits of 80, 160, 320 and 640 ticks the node passes over the blocks from 4 on and the audit ends.
    // It compared the claims of blocks 0 and 1 and of no other: what is owed begins at block 2.
    let first = SCENARIO.first_window();
    let ended = |_: &M, all: &[Act]| !audits_ended(all).is_empty();
    let (m, disk, all, _) = audits_answered(3_000, ended, |m, message| match message {
        q @ Message::DigestAsk { .. } => {
            let mut reply = digests_apart(m, q, u64::MAX, false);
            if let Message::Digests { entries, .. } = &mut reply {
                entries.truncate(2);
            }
            Some(reply)
        }
        Message::Probe { windows } if windows.iter().any(|w| *w >= first + 4 * 2) => None,
        other => answer(m, &Peer::SameEverywhere, other),
    });
    assert_eq!(audits_ended(&all), [(0, 2)]);
    let (from, _, next) = m.unaudited_with(1).expect("the rest is owed");
    assert_eq!((from, next), (first + 2 * 2, 2));
    let mut back = machine_in(0, 3, 2, Bugs::none());
    start(&mut back, false, &disk.log, &disk.marks);
    assert_eq!(
        back.unaudited_with(1).map(|o| o.0),
        Some(first + 2 * 2),
        "the log says the same"
    );
}

// REQ: OA-NOD-041
#[test]
fn a_block_a_peer_never_answers_for_is_passed_over_stays_owed_and_is_said() {
    // Derivation: blocks of 2 windows; peer 1's claims differ in blocks 5 and 7 and it never
    // answers for block 5. If it says the block is too large the audit goes on at once: all is over in
    // 30 ticks. If it says nothing the node asks again after 80, 160, 320 and 640 ticks, each time
    // for 10 ticks, and after the last, when a bucket would have filled (512 ticks), passes over it:
    // 1,250 ticks and a few, and not before. In both cases block 7 is asked for and the audit ends past
    // it, what is owed begins at block 5 and not later, and the node says that the audit could not
    // cover it. In the 1,000 ticks after, block 5 is not asked for again. Started again from its log
    // the node owes the same.
    let window = SCENARIO.first_window() + 5 * 2;
    for (too_large, least, most) in [(true, 1, 30), (false, 1_250, 1_400)] {
        let (mut m, mut disk, all, ticks) = audit_with_a_block_not_answered(too_large, 2_000);
        assert!((least..=most).contains(&ticks), "{ticks} ticks");
        assert!(audit_messages(&all).contains(&Message::ClaimsAsk { block: 7 }));
        let (from, _, next) = m.unaudited_with(1).expect("block 5 stays owed");
        assert_eq!(from, window);
        assert!(next > 7, "{next}");
        let said = all.iter().rev().find_map(|a| match a {
            Action::Publish(Notice::Owed { audits, .. }) => audits.iter().find(|a| a.peer == 1),
            _ => None,
        });
        assert!(
            said.is_some_and(|a| a.passed && a.from == window),
            "{said:?}"
        );
        for _ in 0..1_000 {
            let probe = Message::Probe {
                windows: Vec::new(),
            };
            deliver(&mut m, &mut disk, 1, probe);
            let actions = tick_read(&mut m, &mut disk);
            assert!(!audit_messages(&actions).contains(&Message::ClaimsAsk { block: 5 }));
        }
        let mut back = machine_in(0, 3, 2, Bugs::none());
        let mut again = Disk {
            log: disk.log.clone(),
            marks: disk.marks.clone(),
        };
        start(&mut back, false, &again.log, &disk.marks);
        tick(&mut back, &mut again);
        assert_eq!(
            back.unaudited_with(1).map(|o| (o.0, o.2)),
            Some((window, 5))
        );
    }
}

// REQ: OA-NOD-041
#[test]
fn an_audit_that_finds_nothing_ends_and_asks_nothing_more_until_a_block_leaves_memory() {
    // Derivation: node 0 has adopted 30 windows (blocks of 2) and heard peer 1 again after 40 s
    // of silence. Peer 1 answers the ask for digests with the node's own digests: nothing differs.
    // The audit ends with `Notice::Audit` (no block of claims; the 3 blocks of the gap that had not left
    // memory are scanned with the peer, who holds the same points), what it covered
    // is owed no longer, and the node asks the peer for nothing in the 100 ticks that follow,
    // in which no window is adopted and so no block leaves memory. A peer that is heard and does
    // not answer waits (`audit_waits_until`) from `SEARCH_WAIT_TICKS` (80) ticks, doubling.
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let ask = digest_ask(&mut m, &mut disk);
    let reply = digests_apart(&m, &ask, u64::MAX, false);
    let mut ended = deliver(&mut m, &mut disk, 1, reply);
    // The peer holds what the node does in every window, and answers the questions about the
    // windows of the gap that are not in a block yet; the blocks that leave memory while the audit
    // goes on are audited by the next.
    let peer = Peer::SameEverywhere;
    for _ in 0..60 {
        let mut actions = tick_read(&mut m, &mut disk);
        ended.extend(actions.clone());
        while !actions.is_empty() {
            let mut next = Vec::new();
            for action in &actions {
                match action {
                    Action::Send {
                        to: 1,
                        message: q @ Message::DigestAsk { .. },
                    } => {
                        let reply = digests_apart(&m, q, u64::MAX, false);
                        next.extend(deliver(&mut m, &mut disk, 1, reply));
                    }
                    Action::Send { to: 1, message } => {
                        if let Some(reply) = answer(&m, &peer, message) {
                            next.extend(deliver(&mut m, &mut disk, 1, reply));
                        }
                    }
                    _ => {}
                }
            }
            ended.extend(next.clone());
            actions = next;
        }
        if m.auditing().is_none()
            && m.unaudited_with(1)
                .is_none_or(|(_, _, next)| next >= m.digested_blocks())
        {
            break;
        }
    }
    let said: Vec<_> = ended
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Audit { peer, claims, .. }) => Some((*peer, *claims)),
            _ => None,
        })
        .collect();
    // No block of claims differs, in any audit.
    assert!(
        !said.is_empty() && said.iter().all(|a| *a == (1, 0)),
        "{said:?}"
    );
    assert!(!ended.iter().any(|a| matches!(
        a,
        Action::Publish(Notice::Equivocation { .. } | Notice::Voided { .. })
    )));
    assert!(m.auditing().is_none());
    for _ in 0..100 {
        deliver(
            &mut m,
            &mut disk,
            1,
            Message::Probe {
                windows: Vec::new(),
            },
        );
        let actions = tick_read(&mut m, &mut disk);
        assert!(audit_messages(&actions).is_empty(), "{actions:?}");
    }
    // A peer that does not answer.
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let _ = digest_ask(&mut m, &mut disk);
    let mut waited = None;
    for _ in 0..60 {
        deliver(
            &mut m,
            &mut disk,
            1,
            Message::Probe {
                windows: Vec::new(),
            },
        );
        tick_read(&mut m, &mut disk);
        if let Some(until) = m.audit_waits_until(1) {
            waited = Some(until);
            break;
        }
    }
    assert!(waited.is_some(), "a peer that does not answer waits");
}
