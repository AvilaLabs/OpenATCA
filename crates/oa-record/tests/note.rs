//! The checkpoint text, the signed-note framing, the one signer trait and its operational policy,
//! and the comparison rules.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_record::{
    accept, agreed_checkpoint, base64_decode, base64_encode, check_snapshot, compare,
    majority_checkpoint, picture_hash, publish, window_number, AcceptError, Agreement,
    CheckpointBody, InputHasher, Majority, Note, NoteSigner, Policy, Shadow, SignError,
    SignatureLine, SnapshotClaim, SnapshotRefusal, Unsigned, Verdict, Window, MAX_SIGNATURES,
    SHADOW_MATCHES, WINDOW_NS,
};

fn body(number: u64, size: u64, tag: u8) -> CheckpointBody {
    CheckpointBody {
        origin: "openatca.org/node/zau/a".into(),
        size,
        root: [tag; 32],
        window: Window {
            number,
            first: size.saturating_sub(5),
            end: size,
        },
        inputs: [tag.wrapping_add(1); 32],
        state: [tag.wrapping_add(2); 32],
    }
}

// REQ: OA-NOD-003
#[test]
fn the_checkpoint_text_has_the_c2sp_lines_in_order_and_reads_back() {
    let b = body(7, 100, 9);
    let text = b.to_text().unwrap();
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines[0], "openatca.org/node/zau/a");
    assert_eq!(lines[1], "100");
    assert_eq!(lines[2], base64_encode(&[9; 32]));
    assert_eq!(lines[3], "window 7 95 100");
    assert_eq!(lines[4], format!("inputs {}", base64_encode(&[10; 32])));
    assert_eq!(lines[5], format!("state {}", base64_encode(&[11; 32])));
    assert_eq!(lines[6], "");
    assert!(text.ends_with('\n'));
    assert_eq!(CheckpointBody::parse(&text).unwrap(), b);
}

// REQ: OA-NOD-003
#[test]
fn a_checkpoint_text_that_is_not_exactly_that_shape_is_refused() {
    let good = body(7, 100, 9).to_text().unwrap();
    for bad in [
        good.replacen("100", "0100", 1),
        good.replacen("100", "+100", 1),
        good.replacen("window", "windows", 1),
        good.replacen("state", "State", 1),
        good.trim_end().to_owned(),
        format!("{good}extra\n"),
        good.replacen("window 7 95 100", "window 7 101 100", 1),
        good.replacen("window 7 95 100", "window 7 95 100 1", 1),
        good.replacen(&base64_encode(&[9; 32]), "AAAA", 1),
        good.replacen("openatca.org/node/zau/a", "has space", 1),
        String::new(),
    ] {
        assert!(CheckpointBody::parse(&bad).is_err(), "{bad:?}");
    }
    let mut long = body(1, 1, 1);
    long.origin = "o".repeat(97);
    assert!(long.to_text().is_err());
    long.origin = String::new();
    assert!(long.to_text().is_err());
}

// REQ: OA-NOD-003
#[test]
fn base64_is_canonical_and_round_trips() {
    for len in 0..40usize {
        let data: Vec<u8> = (0..len as u8).map(|b| b.wrapping_mul(37)).collect();
        assert_eq!(base64_decode(&base64_encode(&data)).unwrap(), data);
    }
    assert_eq!(base64_encode(b"Man"), "TWFu");
    assert_eq!(base64_encode(b"Ma"), "TWE=");
    assert_eq!(base64_encode(b"M"), "TQ==");
    for bad in [
        "TWF", "TWE", "TW=u", "TQ=A", "TR==", "TWF u", "=WFu", "T===", "TWE=TWFu",
    ] {
        assert!(base64_decode(bad).is_err(), "{bad}");
    }
}

// REQ: OA-NOD-004
#[test]
fn a_note_is_the_text_a_blank_line_and_signature_lines() {
    let text = body(1, 10, 3).to_text().unwrap();
    let unsigned = Note {
        text: text.clone(),
        signatures: vec![],
    };
    assert_eq!(unsigned.to_text().unwrap(), format!("{text}\n"));
    assert_eq!(Note::parse(&unsigned.to_text().unwrap()).unwrap(), unsigned);
    let signed = Note {
        text,
        signatures: vec![SignatureLine {
            name: "node-a".into(),
            payload: vec![1, 2, 3, 4, 5],
        }],
    };
    let wire = signed.to_text().unwrap();
    assert!(wire.contains("\n\n\u{2014} node-a "));
    assert_eq!(Note::parse(&wire).unwrap(), signed);
    for bad in [
        wire.replacen('\u{2014}', "-", 1),
        wire.replacen("node-a", "node+a", 1),
        wire.replacen("\n\n", "\n", 1),
        wire.trim_end().to_owned(),
        format!("{wire}\u{2014} x\n"),
    ] {
        assert!(Note::parse(&bad).is_err(), "{bad:?}");
    }
    let mut many = signed;
    many.signatures = (0..=MAX_SIGNATURES)
        .map(|i| SignatureLine {
            name: format!("n{i}"),
            payload: vec![1],
        })
        .collect();
    assert!(many.to_text().is_err());
}

struct Pretend;
impl NoteSigner for Pretend {
    fn sign(&self, _text: &str) -> Result<Vec<SignatureLine>, SignError> {
        Err(SignError::Unavailable)
    }
    fn verify(&self, note: &Note) -> Result<usize, SignError> {
        Ok(note.signatures.len())
    }
}

// REQ: OA-NOD-005
#[test]
fn the_only_signer_here_writes_no_signature_and_operational_mode_refuses_an_unsigned_note() {
    let b = body(2, 20, 4);
    let note = publish(&b, &Unsigned).unwrap();
    assert!(note.signatures.is_empty());
    assert_eq!(
        accept(&note, &Unsigned, Policy::Operational).err(),
        Some(AcceptError::Unsigned)
    );
    let ok = accept(&note, &Unsigned, Policy::Rehearsal).unwrap();
    assert_eq!((ok.body, ok.verified), (b.clone(), 0));
    // A line that claims a signature does not count: the signer verified none of it.
    let mut claimed = note.clone();
    claimed.signatures.push(SignatureLine {
        name: "node-a".into(),
        payload: vec![0; 68],
    });
    assert_eq!(
        accept(&claimed, &Unsigned, Policy::Operational).err(),
        Some(AcceptError::Unsigned)
    );
    // A signer that does verify is accepted in operational mode (a stand-in for stage 2).
    assert_eq!(
        accept(&claimed, &Pretend, Policy::Operational)
            .unwrap()
            .verified,
        1
    );
    assert_eq!(
        publish(&b, &Pretend).err(),
        Some(AcceptError::Sign(SignError::Unavailable))
    );
    // Text that is not a checkpoint is refused whatever the policy.
    let junk = Note {
        text: "junk\n".into(),
        signatures: vec![],
    };
    assert!(matches!(
        accept(&junk, &Unsigned, Policy::Rehearsal),
        Err(AcceptError::Note(_))
    ));
}

// REQ: OA-NOD-006
#[test]
fn windows_hashes_and_the_comparison_classes_follow_the_input_hash() {
    assert_eq!(window_number(0), Some(0));
    assert_eq!(window_number(WINDOW_NS - 1), Some(0));
    assert_eq!(window_number(WINDOW_NS), Some(1));
    assert_eq!(window_number(-1), None);
    let mut a = InputHasher::new();
    let mut b = InputHasher::new();
    a.add(&[1; 32]);
    a.add(&[2; 32]);
    b.add(&[2; 32]);
    b.add(&[1; 32]);
    assert_eq!(a.count(), 2);
    assert_ne!(a.finish(), b.finish(), "order is part of the hash");
    assert_eq!(a.count(), 0, "finish starts the window again");
    assert_ne!(picture_hash(&[[1; 32]]), picture_hash(&[[1; 32], [1; 32]]));

    let base = body(3, 50, 7);
    assert_eq!(compare(&base, &base.clone()), Verdict::Agree);
    let mut other_state = base.clone();
    other_state.state = [0; 32];
    assert_eq!(compare(&base, &other_state), Verdict::Compute);
    let mut other_inputs = base.clone();
    other_inputs.inputs = [0; 32];
    assert_eq!(compare(&base, &other_inputs), Verdict::DataPath);
    // Different inputs decide the class even when the state differs too.
    other_inputs.state = [0; 32];
    assert_eq!(compare(&base, &other_inputs), Verdict::DataPath);
    let mut other_size = base.clone();
    other_size.size = 49;
    assert_eq!(compare(&base, &other_size), Verdict::DataPath);
    let mut other_root = base.clone();
    other_root.root = [0; 32];
    assert_eq!(compare(&base, &other_root), Verdict::DataPath);
    let mut other_window = base.clone();
    other_window.window.number = 4;
    assert_eq!(compare(&base, &other_window), Verdict::Unaligned);
}

/// `body` as peer `who` gives it.
fn from(who: &str, mut b: CheckpointBody) -> CheckpointBody {
    b.origin = format!("openatca.org/node/zau/{who}");
    b
}

/// The same claim with a different picture.
fn odd(b: &CheckpointBody) -> CheckpointBody {
    let mut o = b.clone();
    o.state = [0; 32];
    o
}

// REQ: OA-NOD-006
#[test]
fn a_checkpoint_is_agreed_only_when_two_peers_hold_the_same_one() {
    let a = body(3, 50, 7);
    assert_eq!(agreed_checkpoint(&[]), Agreement::None);
    assert_eq!(agreed_checkpoint(&[from("a", a.clone())]), Agreement::None);
    assert_eq!(
        agreed_checkpoint(&[from("a", a.clone()), from("b", odd(&a))]),
        Agreement::None
    );
    // Two of three, whichever place the odd one stands in.
    let set = [
        from("a", a.clone()),
        from("b", a.clone()),
        from("c", odd(&a)),
    ];
    for order in [
        [0, 1, 2],
        [2, 0, 1],
        [1, 2, 0],
        [0, 2, 1],
        [2, 1, 0],
        [1, 0, 2],
    ] {
        let shuffled: Vec<_> = order.iter().map(|i| set[*i].clone()).collect();
        let Agreement::Agreed(at) = agreed_checkpoint(&shuffled) else {
            panic!("two of three agree");
        };
        assert_eq!(shuffled[at].state, a.state, "the agreed claim is a's");
    }
}

/// A claim of `window` 3 made by the member `origin`, in the state `tag`.
fn claim_of(origin: usize, tag: u8) -> CheckpointBody {
    let mut b = body(3, 50, 7);
    b.origin = format!("m{origin}");
    b.state = [tag; 32];
    b
}

// REQ: OA-NOD-030
#[test]
fn a_claim_is_decided_only_by_more_than_half_of_the_list_and_never_undone_by_a_later_one() {
    // Derivation: for a list of N members up to 7, every sequence of N members' claims in the
    // order they arrive, each one right (R), wrong (W), wrong another way (V) or not heard (U):
    // 4^N sequences, which is every assignment and every order of arrival (the order up to
    // symmetry is among them). After each arrival the set of what has come (the unheard ones add
    // nothing but stay in N) is judged. A claim is Decided only when a state has strictly more
    // than N / 2 holders, counted here from the sequence and not by the function; the claim it
    // names is then the right one whenever the wrong ones that agree are at most N / 2, so no
    // honest member is named in that case; a claim decided at one arrival is the same claim at
    // every later one (the claims only add holders); and when the whole list has been heard a
    // claim with more than half of it is decided.
    for n in 1..=7usize {
        for code in 0..4usize.pow(n as u32) {
            let kinds: Vec<usize> = (0..n).map(|i| (code >> (2 * i)) & 3).collect();
            let count = |k: usize| kinds.iter().filter(|x| **x == k).count();
            let wrong_most = count(1).max(count(2));
            let mut set: Vec<CheckpointBody> = Vec::new();
            let mut decided: Option<[u8; 32]> = None;
            for (i, kind) in kinds.iter().enumerate() {
                if *kind != 3 {
                    set.push(claim_of(i, [1, 2, 3, 0][*kind]));
                }
                let heard = |tag: u8| set.iter().filter(|b| b.state == [tag; 32]).count();
                let result = majority_checkpoint(&set, n);
                let expected = [1u8, 2, 3].into_iter().find(|t| heard(*t) * 2 > n);
                match result {
                    Majority::Decided(at) => {
                        let state = set[at].state;
                        assert!(heard(state[0]) * 2 > n, "{kinds:?} at {i}");
                        assert_eq!(Some(state[0]), expected, "{kinds:?} at {i}");
                        if wrong_most * 2 <= n {
                            assert_eq!(state, [1; 32], "an honest member is named: {kinds:?}");
                        }
                        if let Some(before) = decided {
                            assert_eq!(before, state, "a naming undone: {kinds:?}");
                        }
                        decided = Some(state);
                    }
                    _ => {
                        assert_eq!(expected, None, "{kinds:?} at {i}");
                        assert_eq!(decided, None, "a naming undone: {kinds:?} at {i}");
                    }
                }
            }
            if count(0) * 2 > n {
                assert_eq!(decided, Some([1; 32]), "{kinds:?}");
            }
        }
    }
}

// REQ: OA-NOD-006
#[test]
fn two_claims_that_each_have_two_peers_are_a_split_in_every_order() {
    let a = body(3, 50, 7);
    let set = [
        from("a", a.clone()),
        from("b", a.clone()),
        from("c", odd(&a)),
        from("d", odd(&a)),
    ];
    // All 24 orders give the same answer.
    let mut orders = 0;
    for i in 0..4 {
        for j in (0..4).filter(|j| *j != i) {
            for k in (0..4).filter(|k| *k != i && *k != j) {
                let l = 6 - i - j - k;
                let shuffled = [
                    set[i].clone(),
                    set[j].clone(),
                    set[k].clone(),
                    set[l].clone(),
                ];
                assert_eq!(agreed_checkpoint(&shuffled), Agreement::Split);
                orders += 1;
            }
        }
    }
    assert_eq!(orders, 24);
    // Three against two is a split too: count does not decide.
    let five = [
        from("a", a.clone()),
        from("b", a.clone()),
        from("c", a.clone()),
        from("d", odd(&a)),
        from("e", odd(&a)),
    ];
    assert_eq!(agreed_checkpoint(&five), Agreement::Split);
    let reversed: Vec<_> = five.iter().rev().cloned().collect();
    assert_eq!(agreed_checkpoint(&reversed), Agreement::Split);
    // Three against one is agreed.
    let four = [
        from("a", a.clone()),
        from("b", odd(&a)),
        from("c", a.clone()),
        from("d", a.clone()),
    ];
    assert_eq!(agreed_checkpoint(&four), Agreement::Agreed(0));
}

// REQ: OA-NOD-006
#[test]
fn one_origin_is_one_peer_and_a_peer_that_contradicts_itself_counts_for_neither_claim() {
    let a = body(3, 50, 7);
    // The same origin listed twice is one peer.
    assert_eq!(
        agreed_checkpoint(&[from("a", a.clone()), from("a", a.clone())]),
        Agreement::None
    );
    assert_eq!(
        agreed_checkpoint(&[
            from("a", a.clone()),
            from("a", a.clone()),
            from("b", odd(&a))
        ]),
        Agreement::None
    );
    // One origin giving two claims is counted for neither, so it cannot make either a majority or a split.
    let set = [
        from("a", a.clone()),
        from("b", a.clone()),
        from("b", odd(&a)),
        from("c", odd(&a)),
    ];
    assert_eq!(agreed_checkpoint(&set), Agreement::None);
}

// REQ: OA-NOD-007
#[test]
fn a_snapshot_is_accepted_only_at_the_agreed_position_and_hashes() {
    let agreed = body(5, 60, 8);
    let claim = SnapshotClaim {
        window: 5,
        size: 60,
        root: agreed.root,
        picture: agreed.state,
    };
    assert_eq!(check_snapshot(&claim, &agreed), Ok(()));
    let cases = [
        (
            SnapshotClaim { window: 6, ..claim },
            SnapshotRefusal::Window,
        ),
        (SnapshotClaim { size: 59, ..claim }, SnapshotRefusal::Size),
        (
            SnapshotClaim {
                root: [0; 32],
                ..claim
            },
            SnapshotRefusal::Root,
        ),
        (
            SnapshotClaim {
                picture: [0; 32],
                ..claim
            },
            SnapshotRefusal::Picture,
        ),
    ];
    for (bad, why) in cases {
        assert_eq!(check_snapshot(&bad, &agreed), Err(why));
    }
}

// REQ: OA-NOD-007
#[test]
fn a_rebuilt_node_is_trusted_after_exactly_n_matches_in_a_row() {
    assert_eq!(SHADOW_MATCHES, 12);
    let mut s = Shadow::new(SHADOW_MATCHES);
    for _ in 0..SHADOW_MATCHES - 1 {
        s.observe(Verdict::Agree);
    }
    assert!(!s.trusted());
    s.observe(Verdict::Compute);
    assert_eq!(s.matched(), 0);
    for _ in 0..SHADOW_MATCHES - 1 {
        s.observe(Verdict::Agree);
    }
    assert!(!s.trusted());
    s.observe(Verdict::Agree);
    assert!(s.trusted());
    s.observe(Verdict::DataPath);
    assert!(!s.trusted());
    s.observe(Verdict::Unaligned);
    assert_eq!(s.matched(), 0);
}
