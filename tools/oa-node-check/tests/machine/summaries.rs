//! The question for the summaries a node lacks: the answer has what the asker does not hold, and no more.

use super::*;

/// What the node gives peer 1, which says it has `held` of `window`: the member of each summary, and
/// of each proof.
fn given(
    m: &mut M,
    disk: &mut Disk,
    window: u64,
    held: Vec<(usize, Option<[u8; 32]>)>,
) -> (Vec<usize>, Vec<usize>) {
    let actions = deliver(m, disk, 1, Message::SummariesAsk { window, held });
    let (mut summaries, mut proofs) = (Vec::new(), Vec::new());
    for action in &actions {
        match action {
            Action::Send {
                to: 1,
                message: Message::Summary { member, .. },
            } => summaries.push(*member),
            Action::Send {
                to: 1,
                message: Message::Void { member, .. },
            } => proofs.push(*member),
            _ => {}
        }
    }
    (summaries, proofs)
}

// REQ: OA-NOD-070
#[test]
fn an_answer_has_only_what_the_asker_does_not_say_it_holds() {
    // Derivation: node 0 of three holds a summary of each of the others for a window it has not come to. An
    // asker that holds the same summary of member 2 is given nothing, and one that holds none, another
    // one, or a proof is given the node's: the last two show the one of them that lacks it that member 2
    // signed two. Its own summary is never given back to it. Once the node has the proof it gives that
    // to whoever does not say it has it.
    let (mut m, mut disk, _) = search_node(8);
    let window = m.next_window() + 1;
    // The helper gave member 2's summary of it, with no report.
    assert!(m.holds_summary(2, window));
    let same = Some(summary_of(window, Vec::new()).inputs);
    deliver(&mut m, &mut disk, 1, summary_of_size(1, window, 2, 0));
    for (held, summaries) in [
        (vec![], vec![2]),
        (vec![(1, Some([9; 32])), (2, same)], vec![]),
        (vec![(2, Some([9; 32]))], vec![2]),
        (vec![(2, None)], vec![2]),
    ] {
        tick(&mut m, &mut disk);
        let answer = given(&mut m, &mut disk, window, held.clone());
        assert_eq!(answer, (summaries, vec![]), "{held:?}");
    }
    deliver(&mut m, &mut disk, 2, summary_of_size(2, window, 4, 0));
    assert!(m.is_void(2, window));
    for (held, proofs) in [(vec![(2, same)], vec![2]), (vec![(2, None)], vec![])] {
        tick(&mut m, &mut disk);
        let answer = given(&mut m, &mut disk, window, held.clone());
        assert_eq!(answer, (vec![], proofs), "{held:?}");
    }
}

// REQ: OA-NOD-070
#[test]
fn a_peer_is_answered_once_a_tick_about_a_window_and_about_eighteen_windows_at_most() {
    // Derivation: an honest node asks about a window once a tick, and about at most 8 windows it has not
    // adopted, 8 adopted without a member that is heard and 2 without one that is not. The node holds
    // two summaries of each of its 20 windows, so each question that says nothing is held has an answer.
    let (mut m, mut disk, _) = search_node(20);
    let first = SCENARIO.first_window();
    for _ in 0..2 {
        tick(&mut m, &mut disk);
        let mut answered = 0;
        for window in (first..first + 20).flat_map(|window| [window; 2]) {
            let (summaries, _) = given(&mut m, &mut disk, window, Vec::new());
            answered += usize::from(!summaries.is_empty());
        }
        assert_eq!(answered, 18);
    }
}

// REQ: OA-NOD-023
#[test]
fn a_member_whose_summary_of_an_old_window_made_the_node_read_its_log_is_asked_for_it_then() {
    // Derivation: node 0 of three keeps two windows and has adopted more than 45 alone. Member 1
    // gives its summary of the first window, which left memory long ago, and makes no claim: it is
    // a node that started again with its frames late, which freezes its windows and adopts none,
    // so it has no checkpoint that shows the window. The node does not hold the window and reads
    // its log in the next tick. It then asks member 1 what it has of the window, within the 60
    // ticks it holds the block; given the summary again it takes it in, and the read, which
    // brought a member, is not told to member 1 as one that brought nothing. A node that asked
    // only for what a claim shows would hold the block for 60 ticks, ask nobody, and tell member
    // 1 to wait 80 ticks for the next read: 140 ticks for a summary it was handed.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..260 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    let first = SCENARIO.first_window();
    assert!(m.next_window() - first > 45);
    let summary = || signed_summary(1, summary_of(first, Vec::new()));
    let held = |m: &M| m.cover().get(0).unwrap().present & 0b10 != 0;
    let asks = |a: &Act| match a {
        Action::Send {
            to: 1,
            message: Message::SummariesAsk { window, .. },
        } => *window == first,
        _ => false,
    };
    deliver(&mut m, &mut disk, 1, summary());
    assert!(!held(&m));
    let (mut read, mut asked, mut waits) = (Vec::new(), Vec::new(), Vec::new());
    for t in 0..100u64 {
        let actions = tick_read(&mut m, &mut disk);
        if sessions(&actions) > 0 {
            read.push(t);
        }
        if actions.iter().any(asks) {
            if asked.is_empty() {
                deliver(&mut m, &mut disk, 1, summary());
            }
            asked.push(t);
        }
        waits.extend(log_waits(&actions, 1));
    }
    assert_eq!(read, [0]);
    assert!(asked.first().is_some_and(|t| *t < 60), "{asked:?}");
    assert!(held(&m), "the summary given again is taken in");
    assert!(waits.is_empty(), "{waits:?}");
}
