//! A search with a peer the node does not read its log for: it compares the signed headers it kept of
//! the windows that left memory, and asks about what it can compare before what it cannot.

use super::*;

/// What the node asked peer 1 for headers at, the windows made void and the reads of its log, by tick,
/// over `ticks` ticks in which peer 1 shows another record every 4 and says each tick that it does not
/// read its log for `told` more.
fn shut_search(
    m: &mut M,
    disk: &mut Disk,
    peer: &Peer,
    (ticks, told): (u64, u64),
) -> (Vec<u64>, Vec<(u64, u64)>, Vec<u64>) {
    let peers = [(1, peer.clone())];
    let (mut headers, mut found, mut reads) = (Vec::new(), Vec::new(), Vec::new());
    for t in 1..=ticks {
        if t % 4 == 1 {
            let claim = claim_apart(m, 1);
            deliver(m, disk, 1, claim);
        }
        deliver(m, disk, 1, Message::LogWait { ticks: told });
        let (asked, notices) = search_tick(m, disk, &peers);
        let heads = asked.iter().filter(|(_, kind, _)| *kind == "heads");
        headers.extend(heads.map(|_| t));
        for notice in notices {
            match notice {
                Notice::Voided { window, .. } => found.push((window, t)),
                Notice::Deep { .. } => reads.push(t),
                _ => {}
            }
        }
    }
    (headers, found, reads)
}

// REQ: OA-NOD-032
#[test]
fn a_search_compares_the_headers_it_kept_while_the_log_is_shut_for_its_peer() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. The record of peer 1 differs
    // from the third window on, which left memory 22 windows ago, and peer 1 says each tick that it
    // does not read its log for 200 more. The node kept the signed headers of that window: it asks
    // peer 1 for its headers in the first ticks, the two headers of member 2 are the proof, and the
    // node reads its log only after that, for itself. Put off until the log is read for the peer,
    // no header is asked for in these 40 ticks and member 2 is not void.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_compared(30);
    let peer = differs_from_the_third_window();
    let (headers, found, reads) = shut_search(&mut m, &mut disk, &peer, (40, 200));
    let asked = headers.first().copied().expect("headers asked for");
    assert!(asked <= 2 * SEARCH_AFTER_TICKS + 4, "{headers:?}");
    let proof = found.iter().find(|(w, _)| *w == first + 2).map(|(_, t)| *t);
    assert!(proof.is_some_and(|t| t <= asked + 2), "{found:?}");
    assert!(reads.iter().all(|t| Some(*t) >= proof), "{reads:?}");
}

// REQ: OA-NOD-032
#[test]
fn a_peer_the_log_is_shut_for_is_given_the_headers_kept_of_a_window_that_left_memory() {
    // Derivation: the same node. Peer 1 asks for the headers of the third window. With the log open
    // for it the node notes the question for its next read and answers nothing yet. Once peer 1 has
    // said that it does not read its log for 50 ticks the node does not read for it either, and
    // answers at once from the headers it kept, its own and member 2's, without a read.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_compared(30);
    let ask = || Message::HeadsAsk {
        windows: vec![first + 2],
    };
    let heads = |actions: &[Act]| {
        actions.iter().find_map(|a| match a {
            Action::Send {
                to: 1,
                message: Message::Heads { entries },
            } => Some(entries.clone()),
            _ => None,
        })
    };
    let open = deliver(&mut m, &mut disk, 1, ask());
    assert!(heads(&open).is_none(), "answered without the window");
    deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: 50 });
    let shut = deliver(&mut m, &mut disk, 1, ask());
    let entries = heads(&shut).expect("the headers kept");
    let members: Vec<usize> = entries.iter().map(|(member, _)| *member).collect();
    assert_eq!(members, [0, 2]);
    assert!(entries.iter().all(|(_, s)| s.header.window == first + 2));
    let read = |a: &Act| matches!(a, Action::ReadLog { .. });
    assert!(!shut.iter().any(read), "read its log for the peer");
}

// REQ: OA-NOD-032
#[test]
fn a_node_that_started_again_has_the_headers_of_the_windows_of_its_log() {
    // Derivation: the same node, made again from its disk: at a start it reads its whole log, and keeps
    // the headers of the summaries in it before they leave memory. Asked by a peer it does not read
    // its log for, it gives the two headers of the third window, as the node that never stopped does.
    let first = SCENARIO.first_window();
    let (_, mut disk, _) = search_node_compared(30);
    let mut m = machine_in(0, 3, 6, Bugs::none());
    let (log, marks) = (disk.log.clone(), disk.marks.clone());
    let actions = start(&mut m, false, &log, &marks);
    settle(&mut m, &mut disk, actions);
    deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: 50 });
    let windows = vec![first + 2];
    let answer = deliver(&mut m, &mut disk, 1, Message::HeadsAsk { windows });
    let members: Vec<usize> = answer
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                to: 1,
                message: Message::Heads { entries },
            } => Some(entries.iter().map(|(member, _)| *member)),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(members, [0, 2]);
}

// REQ: OA-NOD-032
#[test]
fn a_window_whose_headers_are_at_hand_is_asked_about_before_one_that_waits_for_the_log() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 1,060, so its 36th window is older
    // than the 1,024 whose headers it keeps. The record of peer 1 differs there and in the 1,057th,
    // which is in memory, and peer 1 says each tick that it does not read its log for 4 more. The
    // node asks about the window in memory in the first ticks and finds the proof; the old one
    // waits. Asked in the order of the windows, nothing is asked while the log is shut, and the
    // window in memory leaves it unsettled.
    let first = SCENARIO.first_window();
    let (old, new) = (first + 35, first + 1_056);
    let (mut m, mut disk, _) = search_node_compared(1_060);
    let inputs = vec![old, new];
    let peer = Peer::Diverged { from: old, inputs };
    let (headers, found, reads) = shut_search(&mut m, &mut disk, &peer, (60, 4));
    assert!(
        headers
            .first()
            .is_some_and(|t| *t <= 2 * SEARCH_AFTER_TICKS + 4),
        "{headers:?}"
    );
    let windows: Vec<u64> = found.iter().map(|(w, _)| *w).collect();
    assert_eq!(windows, [new], "{found:?}");
    assert!(reads.is_empty(), "read its log for the peer: {reads:?}");
}

// REQ: OA-NOD-032
#[test]
fn a_peer_that_lies_with_the_log_shut_for_it_is_asked_once_a_wait_and_costs_no_read() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. Peer 1 answers every probe
    // with a record that differs in every window and every ask for headers with headers that are
    // not signed, and says each tick that it does not read its log for 4 more. The node asks for the
    // headers of the windows it kept, finds no proof, and searches again after `SEARCH_WAIT_TICKS`
    // (80) and then twice that, as with a peer whose log is open; and it does not read its log
    // once, where a search with the log open reads for each block of the windows found.
    let (mut m, mut disk, _) = search_node_compared(30);
    let (headers, found, reads) =
        shut_search(&mut m, &mut disk, &Peer::DiffersEverywhere, (700, 4));
    assert!(found.is_empty(), "{found:?}");
    assert!(reads.is_empty(), "{reads:?}");
    let begun = |(i, t): (usize, &u64)| i == 0 || *t > headers[i - 1] + 3 * SEARCH_STEP_TICKS;
    let searches: Vec<u64> = headers
        .iter()
        .enumerate()
        .filter(|x| begun(*x))
        .map(|(_, t)| *t)
        .collect();
    assert!(searches.len() >= 3, "{headers:?}");
    assert!(
        searches[1] - searches[0] >= SEARCH_WAIT_TICKS,
        "{searches:?}"
    );
    assert!(
        searches[2] - searches[1] >= 2 * SEARCH_WAIT_TICKS,
        "{searches:?}"
    );
}
