//! Two and three nodes on a real recording (the committed five-minute ZAU excerpt, run through
//! the session's own path to its input log): identical records and checkpoints, the fault
//! classes of docs/NODE_NETWORK.md section 6, a node that fetches what it missed, and a node
//! that starts from a snapshot.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{config, inputs, node, side};
use oa_node_check::{
    compare_histories, rebuild_missing, CatchUpError, Node, RepairError, Snapshot,
};
use oa_record::{
    accept, agreed_checkpoint, compare, publish, verify_consistency, verify_inclusion, AcceptError,
    Agreement, CheckpointBody, Policy, Shadow, SnapshotRefusal, Unsigned, Verdict, SHADOW_MATCHES,
};
use oa_regional_session::input_log::LogInput;

/// Runs `nodes` over the whole recording and returns each one's closed checkpoints.
fn run_all(nodes: &mut [&mut Node]) {
    for input in inputs() {
        for node in nodes.iter_mut() {
            node.consume(input).unwrap();
        }
    }
}

// REQ: OA-NOD-008
#[test]
fn two_nodes_fed_the_same_recording_keep_the_same_record_and_emit_identical_checkpoints() {
    let (mut a, mut b) = (node("a", false), node("b", false));
    run_all(&mut [&mut a, &mut b]);
    let (ca, cb) = (a.checkpoints(), b.checkpoints());
    assert_eq!(ca.len(), 60, "300 s of cutoffs in windows of 5 s");
    assert_eq!(a.size(), inputs().len() as u64);
    // Not the same origin line, but every other field of every checkpoint is the same.
    for (x, y) in ca.iter().zip(&cb) {
        assert_ne!(x.origin, y.origin);
        assert_eq!(
            CheckpointBody {
                origin: y.origin.clone(),
                ..x.clone()
            },
            *y
        );
        assert_eq!(compare(x, y), Verdict::Agree);
    }
    assert!(compare_histories(&ca, &cb)
        .iter()
        .all(|v| v.verdict == Verdict::Agree));
    assert_eq!(a.picture(), b.picture());
    // The pictures move: the check is not comparing a constant.
    let mut states: Vec<_> = ca.iter().map(|c| c.state).collect();
    states.sort_unstable();
    states.dedup();
    assert!(
        states.len() >= 30,
        "{} distinct pictures in 60 windows",
        states.len()
    );
    // Windows are consecutive and tile the record.
    let mut next = 0;
    for c in &ca {
        assert_eq!(c.window.first, next);
        assert!(c.window.end > c.window.first);
        assert_eq!(c.size, c.window.end);
        next = c.window.end;
    }
    // The record proves what it holds: an input is in it, and a later record extends an earlier
    // one, each checked against the roots of the other node's checkpoints.
    let k = 20;
    for index in [0u64, 7, ca[k].size - 1] {
        let leaf = Node::leaf_of(&inputs()[index as usize]).unwrap();
        let proof = a.record().inclusion_proof(index, cb[k].size).unwrap();
        assert!(verify_inclusion(
            &leaf,
            index,
            cb[k].size,
            proof.hashes(),
            &cb[k].root
        ));
        assert!(!verify_inclusion(
            &leaf,
            index + 1,
            cb[k].size,
            proof.hashes(),
            &cb[k].root
        ));
    }
    let last = cb.last().unwrap();
    let proof = a.record().consistency_proof(cb[k].size, last.size).unwrap();
    assert!(verify_consistency(
        cb[k].size,
        last.size,
        &cb[k].root,
        &last.root,
        proof.hashes()
    ));
    // Each checkpoint is a note; unsigned, it reads back in rehearsal and not in operation.
    let note = publish(&ca[k], &Unsigned).unwrap();
    assert!(note.signatures.is_empty());
    let wire = note.to_text().unwrap();
    assert_eq!(oa_record::Note::parse(&wire).unwrap(), note);
    assert_eq!(
        accept(&note, &Unsigned, Policy::Rehearsal).unwrap().body,
        ca[k]
    );
    assert_eq!(
        accept(&note, &Unsigned, Policy::Operational).err(),
        Some(AcceptError::Unsigned)
    );
}

// REQ: OA-NOD-009
#[test]
fn the_same_inputs_with_a_corrupted_state_on_one_node_is_a_compute_fault() {
    let (mut a, mut c, mut b) = (node("a", false), node("c", false), node("b", false));
    let flip_at = 52;
    for (index, input) in inputs().iter().enumerate() {
        if index == flip_at {
            // The engine's memory changes (a cutoff of the future is applied) and the record is
            // not told.
            b.inject_unrecorded(&inputs()[index + 1]);
        }
        for node in [&mut a, &mut c, &mut b] {
            node.consume(input).unwrap();
        }
    }
    // The record of the corrupted node is the same as the others': the same inputs.
    assert_eq!(b.size(), a.size());
    assert_eq!(b.record().root(), a.record().root());
    let (ca, cc, cb) = (a.checkpoints(), c.checkpoints(), b.checkpoints());
    assert!(compare_histories(&ca, &cc)
        .iter()
        .all(|v| v.verdict == Verdict::Agree));
    let against_b = compare_histories(&ca, &cb);
    let first = against_b
        .iter()
        .position(|v| v.verdict != Verdict::Agree)
        .expect("detected");
    assert!(against_b[..first]
        .iter()
        .all(|v| v.verdict == Verdict::Agree));
    // From the first comparison after the flip, the class is compute, never a data-path fault.
    assert!(
        against_b[first..]
            .iter()
            .all(|v| v.verdict == Verdict::Compute),
        "{against_b:?}"
    );
    let window = &ca[first];
    assert!(window.window.first <= flip_at as u64 && (flip_at as u64) < window.window.end + 5);
    assert_eq!(cb[first].inputs, window.inputs);
    assert_ne!(cb[first].state, window.state);
    // Two peers that agree with each other outvote the odd one; the odd one is never averaged in.
    let set = [cb[first].clone(), ca[first].clone(), cc[first].clone()];
    assert_eq!(agreed_checkpoint(&set), Agreement::Agreed(1));
}

/// The index of a cutoff that is neither the first nor the last of its window.
fn inside_a_window(checkpoints: &[CheckpointBody], want: u64) -> u64 {
    let c = checkpoints
        .iter()
        .find(|c| c.window.first < want && want + 1 < c.window.end);
    assert!(c.is_some(), "record {want} is at the edge of a window");
    want
}

// REQ: OA-NOD-010
#[test]
fn a_node_that_missed_an_input_is_a_data_path_fault_fetches_it_and_replays_to_agreement() {
    let reference = {
        let mut r = node("r", false);
        run_all(&mut [&mut r]);
        r.checkpoints()
    };
    let missing = inside_a_window(&reference, 52) as usize;
    let (mut a, mut c, mut b) = (node("a", false), node("c", true), node("b", true));
    let mut repaired: Option<Node> = None;
    let mut agreed_windows = 0;
    let mut detected: Option<CheckpointBody> = None;
    for (index, input) in inputs().iter().enumerate() {
        let from_a = a.consume(input).unwrap().closed;
        let from_c = c.consume(input).unwrap().closed;
        let from_b = match repaired.as_mut() {
            Some(rebuilt) => rebuilt.consume(input).unwrap().closed,
            None if index == missing => None,
            None => b.consume(input).unwrap().closed,
        };
        let (Some(pa), Some(pc)) = (from_a, from_c) else {
            continue;
        };
        let Some(pb) = from_b else { continue };
        if detected.is_some() {
            // After the repair every window agrees again.
            assert_eq!(
                compare(&pa, &pb),
                Verdict::Agree,
                "window {}",
                pa.window.number
            );
            agreed_windows += 1;
            continue;
        }
        match compare(&pa, &pb) {
            Verdict::Agree => continue,
            verdict => assert_eq!(verdict, Verdict::DataPath),
        }
        // First disagreement: two peers agree, the third lacks an input.
        let set = [pa.clone(), pc.clone(), pb.clone()];
        let Agreement::Agreed(at) = agreed_checkpoint(&set) else {
            panic!("two peers agree");
        };
        let agreed = set[at].clone();
        assert_eq!(agreed, pa);
        assert_eq!(pb.size + 1, pa.size);
        assert_ne!(pb.inputs, pa.inputs);
        let before = b.checkpoints();
        let last_agreed_checkpoint = before[before.len() - 2].clone();
        assert_eq!(last_agreed_checkpoint.window.number + 1, pa.window.number);
        let snapshot = b
            .take_snapshot(last_agreed_checkpoint.window.number)
            .unwrap();
        // A peer serves the window's inputs from its record; the node checks them first.
        let served = &inputs()[agreed.window.first as usize..agreed.window.end as usize];
        // A false copy is refused whole: a swapped input, a missing one, an extra one.
        let try_with = |fetched: &[LogInput]| {
            rebuild_missing(
                *duplicate(&snapshot),
                &last_agreed_checkpoint,
                &agreed,
                fetched,
                &config("b", true),
                side("b-refused"),
            )
            .err()
        };
        let mut swapped = served.to_vec();
        swapped[1] = inputs()[0].clone();
        assert_eq!(try_with(&swapped), Some(RepairError::Hash));
        assert_eq!(try_with(&served[1..]), Some(RepairError::Position));
        assert_eq!(
            try_with(&served[..served.len() - 1]),
            Some(RepairError::Position)
        );
        let rebuilt = rebuild_missing(
            snapshot,
            &last_agreed_checkpoint,
            &agreed,
            served,
            &config("b", true),
            side("b2"),
        )
        .unwrap();
        assert_eq!(rebuilt.size(), agreed.size);
        repaired = Some(rebuilt);
        // The cutoff that closed the window comes after the window the rebuilt node replayed.
        assert_eq!(agreed.window.end as usize, index);
        detected = Some(agreed);
        let again = repaired
            .as_mut()
            .unwrap()
            .consume(input)
            .unwrap()
            .closed
            .unwrap();
        assert_eq!(again, {
            let mut x = pa.clone();
            x.origin = again.origin.clone();
            x
        });
        agreed_windows += 1;
    }
    assert!(detected.is_some(), "the loss was found");
    assert!(
        agreed_windows >= 40,
        "{agreed_windows} windows agree after the repair"
    );
    assert_eq!(repaired.unwrap().size(), a.size());
}

// A snapshot holds a whole engine, as a node does: these keep it boxed and out of the test's frame.

#[inline(never)]
fn duplicate(s: &Snapshot) -> Box<Snapshot> {
    Box::new(Snapshot {
        claim: s.claim,
        leaves: s.leaves.clone(),
        runtime: oa_regional_session::runtime::regional_checkpoint_clone(&s.runtime).unwrap(),
    })
}

#[inline(never)]
fn taken(node: &mut Node, window: u64) -> Box<Snapshot> {
    Box::new(node.take_snapshot(window).unwrap())
}

#[inline(never)]
fn started(
    snapshot: Box<Snapshot>,
    agreed: &CheckpointBody,
    name: &str,
    side_name: &str,
) -> Result<Box<Node>, CatchUpError> {
    let config = config(name, false);
    Node::from_snapshot(*snapshot, agreed, &config, side(side_name)).map(Box::new)
}

/// The claim and record of `claim` with the engine of `engine`.
#[inline(never)]
fn forged(claim: &Snapshot, engine: Box<Snapshot>) -> Box<Snapshot> {
    Box::new(Snapshot {
        claim: claim.claim,
        leaves: claim.leaves.clone(),
        runtime: engine.runtime,
    })
}

// REQ: OA-NOD-011
#[test]
fn a_third_node_starts_from_a_snapshot_reaches_the_same_checkpoints_and_is_trusted_after_n_matches()
{
    let closing = 10;
    let (mut a, mut c) = (node("a", true), node("c", false));
    let mut rebuilt: Option<Box<Node>> = None;
    let mut liar: Option<Box<Node>> = None;
    let mut shadow = Shadow::new(SHADOW_MATCHES);
    let mut liar_shadow = Shadow::new(SHADOW_MATCHES);
    let (mut closed, mut matched_windows, mut trusted_at, mut liar_windows) = (0, 0, None, 0);
    for input in inputs() {
        let from_a = a.consume(input).unwrap().closed;
        let from_c = c.consume(input).unwrap().closed;
        let from_d = rebuilt
            .as_mut()
            .and_then(|d| d.consume(input).unwrap().closed);
        let from_liar = liar.as_mut().and_then(|d| d.consume(input).unwrap().closed);
        let (Some(pa), Some(pc)) = (from_a, from_c) else {
            continue;
        };
        closed += 1;
        if let Some(pd) = from_d {
            // Every checkpoint of the third node is the first node's, from the snapshot on.
            assert_eq!(pd.window, pa.window);
            assert_eq!(
                (pd.size, pd.root, pd.inputs, pd.state),
                (pa.size, pa.root, pa.inputs, pa.state)
            );
            shadow.observe(compare(&pa, &pd));
            matched_windows += 1;
            if shadow.trusted() && trusted_at.is_none() {
                trusted_at = Some(matched_windows);
            }
            assert_eq!(shadow.trusted(), matched_windows >= SHADOW_MATCHES);
        }
        if let Some(pl) = from_liar {
            liar_shadow.observe(compare(&pa, &pl));
            liar_windows += 1;
            assert!(
                !liar_shadow.trusted(),
                "a node on a false snapshot is never trusted"
            );
        }
        if closed != closing {
            continue;
        }
        // Peers a and c agree on this checkpoint; a's snapshot at it is offered.
        let agreed = [pa.clone(), pc.clone()];
        let Agreement::Agreed(at) = agreed_checkpoint(&agreed) else {
            panic!("two peers agree");
        };
        let agreed = agreed[at].clone();
        let snapshot = taken(&mut a, agreed.window.number);
        let earlier = taken(&mut a, agreed.window.number - 1);

        // Refused: a position or a hash that is not the agreed checkpoint's.
        let refuse = |edit: &dyn Fn(&mut Snapshot)| {
            let mut s = duplicate(&snapshot);
            edit(&mut s);
            started(s, &agreed, "d", "refused").err().unwrap()
        };
        assert_eq!(
            refuse(&|s| s.claim.picture[0] ^= 1),
            CatchUpError::Refused(SnapshotRefusal::Picture)
        );
        assert_eq!(
            refuse(&|s| s.claim.root[0] ^= 1),
            CatchUpError::Refused(SnapshotRefusal::Root)
        );
        assert_eq!(
            refuse(&|s| s.claim.size += 1),
            CatchUpError::Refused(SnapshotRefusal::Size)
        );
        assert_eq!(
            refuse(&|s| s.claim.window += 1),
            CatchUpError::Refused(SnapshotRefusal::Window)
        );
        // A snapshot whose claim is right but whose leaf hashes are not the record's.
        assert_eq!(refuse(&|s| s.leaves[3][0] ^= 1), CatchUpError::Leaves);

        // Accepted: the third node starts at the agreed position.
        let d = started(duplicate(&snapshot), &agreed, "d", "d").unwrap();
        assert_eq!(d.size(), agreed.size);
        assert_eq!(d.picture(), agreed.state);
        rebuilt = Some(d);
        // The snapshot is of the position before the cutoff that closed the window, which the
        // other nodes have just consumed.
        assert!(rebuilt
            .as_mut()
            .unwrap()
            .consume(input)
            .unwrap()
            .closed
            .is_none());
        // A donor that sends the right hashes with the engine of an earlier window passes the
        // hash check, because the engine has no hash of its own, and is found by replay.
        let mut false_node = started(forged(&snapshot, earlier), &agreed, "e", "e").unwrap();
        false_node.consume(input).unwrap();
        liar = Some(false_node);
    }
    // The first window after the snapshot closes at the second cutoff beyond it.
    assert_eq!(matched_windows, 60 - closing);
    assert_eq!(
        trusted_at,
        Some(SHADOW_MATCHES),
        "trusted at the Nth match, not before"
    );
    assert!(shadow.trusted());
    assert!(liar_windows >= 40, "{liar_windows} windows compared");
    assert_eq!(liar_shadow.matched(), 0);
    assert_eq!(rebuilt.unwrap().size(), a.size());
}
