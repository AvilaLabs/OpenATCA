//! A search with a peer the node does not read its log for: it compares the signed headers it kept of
//! the windows that left memory, and asks about what it can compare before what it cannot. And no
//! search by a node that holds a proof it has not gone back over.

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

/// A tick of the node in which peer 1 answers its probes as `peer` does and gives no header when it
/// is asked for headers. Whether the node asked it anything.
fn tick_without_headers(m: &mut M, disk: &mut Disk, peer: &Peer) -> bool {
    let mut actions = tick_read(m, disk);
    let mut asked = false;
    loop {
        let mut replies: Vec<Message<ToyItem>> = Vec::new();
        for action in &actions {
            let Action::Send { to: 1, message } = action else {
                continue;
            };
            match message {
                Message::Probe { .. } => replies.extend(answer(m, peer, message)),
                Message::HeadsAsk { .. } => replies.push(Message::Heads {
                    entries: Vec::new(),
                }),
                _ => continue,
            }
            asked = true;
        }
        if replies.is_empty() {
            return asked;
        }
        actions = Vec::new();
        for reply in replies {
            actions.extend(deliver(m, disk, 1, reply));
        }
    }
}

// REQ: OA-NOD-032
#[test]
fn a_search_put_off_after_a_window_it_found_was_revised_does_not_wait_longer_for_it() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 1,060. The record of peer 1 differs
    // in the 36th window, older than the headers kept, and in the 1,057th, in memory. Peer 1 says
    // each tick that it does not read its log for 4 more and gives no header of the 1,057th, so each
    // search finds no proof there and is put off for the old window. In each search, after the
    // probes are answered, the node takes in a late empty summary of member 1: the first and the
    // third time for another window in memory, which says nothing of the windows found, and the wait
    // doubles (80, then 160); the second time for the 1,057th itself, so what the peer answered about
    // it may be out of date, and the wait stays 80. A node that forgot that would wait 80, 160, 320.
    let first = SCENARIO.first_window();
    let (old, held) = (first + 35, first + 1_056);
    let (mut m, mut disk, _) = search_node_compared(1_060);
    let inputs = vec![old, held];
    let peer = Peer::Diverged { from: old, inputs };
    let late = [1_054, 1_056, 1_057];
    let mut begun: Vec<u64> = Vec::new();
    for t in 0..400u64 {
        if t % 4 == 0 {
            let claim = claim_apart(&m, 1);
            deliver(&mut m, &mut disk, 1, claim);
        }
        deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: 4 });
        let asked = tick_without_headers(&mut m, &mut disk, &peer);
        if !asked || begun.last().is_some_and(|b| t <= b + SEARCH_STEP_TICKS) {
            continue;
        }
        if let Some(window) = late.get(begun.len()) {
            let summary = summary_of(first + window, Vec::new());
            let before = m.revisions();
            deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
            assert_eq!(m.revisions(), before + 1, "revised in the search at {t}");
        }
        begun.push(t);
    }
    let gaps: Vec<u64> = begun.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(gaps.len(), 3, "{begun:?}");
    for (gap, wait) in gaps.iter().zip([80u64, 80, 160]) {
        assert!((wait..=wait + 10).contains(gap), "{gaps:?}");
    }
}

// REQ: OA-NOD-032
#[test]
fn a_node_that_holds_a_proof_it_has_not_gone_back_over_searches_with_nobody() {
    // Derivation: node 0 of three has adopted 40 windows, all in memory. A late frame in every tick
    // holds its comparison step back, so it goes back over no window. Peer 1 gives it the proof
    // against member 2 for the last window but one: member 2 is void there, and the node's record
    // still holds its reports. Peer 1 shows the node's cover with another record every 4 ticks, and
    // its record differs from that window on. The node asks it nothing in 60 ticks and says nothing
    // of it: a search would find the proof the node already holds, make none, and after three times
    // say that peer 1's record is not what its summaries make. Once the frames are in time the node
    // goes back over the window, and then it asks.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node(40);
    let window = m.next_window() - 2;
    let inputs = vec![window];
    let peers = [(
        1,
        Peer::Diverged {
            from: window,
            inputs,
        },
    )];
    let late = |m: &mut M, disk: &mut Disk| {
        let actions = m.handle(Event::LateFrame);
        settle(m, disk, actions);
    };
    let gone_over = |m: &M| m.cover().get(window - first).unwrap().void >> 2 & 1 == 1;
    late(&mut m, &mut disk);
    let (a, b) = (
        header_signed_by(2, window, 3, 0),
        header_signed_by(2, window, 4, 0),
    );
    let proof = Proof::Two { a, b };
    let void = Message::Void {
        member: 2,
        window,
        proof,
    };
    deliver(&mut m, &mut disk, 1, void);
    assert!(m.is_void(2, window) && !gone_over(&m));
    for t in 0..60u64 {
        late(&mut m, &mut disk);
        if t % 4 == 0 {
            let claim = claim_apart(&m, 1);
            deliver(&mut m, &mut disk, 1, claim);
        }
        let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
        assert!(asked.is_empty(), "asked at {t}: {asked:?}");
        let blamed = |n: &Notice| matches!(n, Notice::Record { .. });
        assert!(!notices.iter().any(blamed), "at {t}: {notices:?}");
    }
    assert!(!gone_over(&m));
    let mut asked_at = None;
    for t in 0..12u64 {
        if t % 4 == 0 {
            let claim = claim_apart(&m, 1);
            deliver(&mut m, &mut disk, 1, claim);
        }
        let (asked, _) = search_tick(&mut m, &mut disk, &peers);
        if !asked.is_empty() {
            asked_at.get_or_insert(t);
        }
    }
    assert!(gone_over(&m));
    assert!(
        asked_at.is_some(),
        "no search once the proof was gone back over"
    );
}

// REQ: OA-NOD-032, OA-NOD-023
#[test]
fn a_node_that_two_reads_did_not_get_to_go_back_over_a_proof_owes_it_still_and_searches_with_nobody(
) {
    // Derivation: node 0 of three keeps 6 windows and has adopted 40, each compared with peers 1
    // and 2. A late frame in every tick holds its comparison step back. Peer 1 gives it the proof
    // against member 2 for the eleventh window, which left memory: the node reads its log for it
    // and holds the block 60 ticks, cannot go back over the window, reads again 20 ticks after
    // and holds it 60 more. Two reads that came to nothing end the reads for a proof, but one the
    // block brought is owed again as the block is let go, so the node does not search meanwhile.
    // Then its frames are in time. Peer 1's record differs from that window on, and it shows so
    // every 4 ticks: the node reads a third time, goes back over the window, and asks peer 1
    // only then. A node that let the proof go after the second read would search with the record
    // it knows to be wrong, come to the window, make no proof of what it was handed before, and
    // after three searches say that peer 1's record is not what its summaries make.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_compared(40);
    let window = first + 10;
    let inputs = vec![window];
    let peers = [(
        1,
        Peer::Diverged {
            from: window,
            inputs,
        },
    )];
    let heard = |m: &mut M, disk: &mut Disk| {
        for peer in [1, 2] {
            let windows = Vec::new();
            deliver(m, disk, peer, Message::Probe { windows });
        }
    };
    let gone_over = |m: &M| m.cover().get(window - first).unwrap().void >> 2 & 1 == 1;
    let (a, b) = (
        header_signed_by(2, window, 3, 0),
        header_signed_by(2, window, 4, 0),
    );
    let proof = Message::Void {
        member: 2,
        window,
        proof: Proof::Two { a, b },
    };
    let actions = m.handle(Event::LateFrame);
    settle(&mut m, &mut disk, actions);
    deliver(&mut m, &mut disk, 1, proof);
    let mut said = Vec::new();
    let reads = |said: &[Notice]| {
        let read = |n: &&Notice| matches!(n, Notice::Deep { .. });
        said.iter().filter(read).count()
    };
    let mut second = None;
    for t in 0..400u64 {
        let actions = m.handle(Event::LateFrame);
        settle(&mut m, &mut disk, actions);
        if t % 4 == 0 {
            heard(&mut m, &mut disk);
        }
        let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
        assert!(asked.is_empty(), "asked at {t}: {asked:?}");
        said.extend(notices);
        if reads(&said) == 2 {
            second.get_or_insert(t);
        }
        // The second read is over 60 ticks after it began.
        if second.is_some_and(|read| t >= read + 62) {
            break;
        }
    }
    assert!(second.is_some(), "{said:?}");
    assert!(!gone_over(&m), "{said:?}");
    let mut asked_at = None;
    for t in 0..120u64 {
        if t % 4 == 0 {
            heard(&mut m, &mut disk);
            let claim = claim_apart(&m, 1);
            deliver(&mut m, &mut disk, 1, claim);
        }
        let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
        said.extend(notices);
        if !asked.is_empty() {
            assert!(gone_over(&m), "asked at {t}: {asked:?} {said:?}");
            asked_at = Some(t);
            break;
        }
    }
    assert!(gone_over(&m) && reads(&said) >= 3, "{said:?}");
    assert!(asked_at.is_some(), "{said:?}");
    let blamed = |n: &Notice| matches!(n, Notice::Record { .. });
    assert!(!said.iter().any(blamed), "{said:?}");
}
