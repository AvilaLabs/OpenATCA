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
