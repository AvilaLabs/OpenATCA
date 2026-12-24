//! The bytes of the messages between nodes (docs/NODE_NETWORK.md section 6d).
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oa_node_check::machine::wire::{message_bytes, message_of};
use oa_node_check::machine::{
    header_of, summary_of, BlockDigest, Cell, ClaimHead, Cover, LaneKind, Message, Point, Proof,
    Signed, SignedHeader, MAX_MEMBERS,
};
use oa_node_check::sim::toy::{item_of, Report, ToyEngine, ToyItem};
use oa_record::{CheckpointBody, Window};

/// One message of each kind, and of each kind of proof, with every list filled.
fn messages() -> Vec<Message<ToyItem>> {
    let window = 358_938_000;
    let (tag, hash, lane) = ([7; 8], [9; 32], LaneKind::Compare);
    let item = item_of(Report {
        source_ns: 5,
        id: 6,
        payload: 7,
    });
    let summary = summary_of(window, vec![[1; 32], [2; 32]]);
    let signed = Signed {
        summary: summary.clone(),
        tag,
    };
    let header = SignedHeader {
        header: header_of(&summary),
        tag,
    };
    let body = CheckpointBody {
        origin: "openatca.test/0".into(),
        size: 3,
        root: hash,
        window: Window {
            number: window,
            first: 1,
            end: 3,
        },
        inputs: hash,
        state: hash,
    };
    let cover = Cover::of_masks(&[3, 3, 1]);
    let point = Point {
        size: 4,
        root: hash,
        inputs: hash,
    };
    let void = |proof| Message::Void {
        member: 2,
        window,
        proof,
    };
    vec![
        Message::Checkpoint {
            lane,
            body: body.clone(),
            cover: cover.clone(),
            tag,
            reply: true,
        },
        Message::Relay {
            lane: LaneKind::Live,
            body: body.clone(),
            cover: Cover::of_masks(&[]),
            tag,
            reply: false,
        },
        Message::Summary {
            member: MAX_MEMBERS - 1,
            summary,
            tag,
        },
        void(Proof::Two {
            a: header,
            b: header,
        }),
        void(Proof::Wrong {
            summary: signed,
            item,
        }),
        Message::Probe {
            windows: vec![window, 1],
        },
        Message::Points {
            entries: vec![(window, point)],
        },
        Message::HeadsAsk {
            windows: vec![window],
        },
        Message::Heads {
            entries: vec![(1, header)],
        },
        Message::DigestAsk { first: 1, count: 2 },
        Message::Digests {
            first: 1,
            entries: vec![BlockDigest {
                inputs: hash,
                claims: hash,
            }],
        },
        Message::ClaimsAsk { block: 8 },
        Message::ClaimHeads {
            block: 8,
            entries: vec![ClaimHead {
                member: 1,
                lane,
                window,
                hash,
                tag,
                cover: Cover::of_masks(&[Cell::of(1).present]),
            }],
        },
        Message::ClaimsTooLarge { block: 8 },
        Message::ClaimAsk {
            member: 1,
            lane,
            window,
            hash,
        },
        Message::ClaimGive {
            member: 1,
            lane,
            body,
            cover,
            tag,
        },
        Message::LogWait { ticks: 12 },
        Message::Request {
            window,
            leaves: vec![hash],
        },
        Message::Report {
            window,
            items: vec![item],
        },
        Message::SummariesAsk {
            window,
            held: vec![(1, Some(hash)), (2, None)],
        },
    ]
}

// REQ: OA-NOD-066
#[test]
fn a_message_comes_back_from_its_bytes_and_no_part_or_change_of_length_is_a_message() {
    // Derivation: the first byte is the kind, so the messages above are of the kinds 0 to 18 when each
    // is there. Every field is read in order and the last byte ends the last one, so a message cut short
    // anywhere lacks a field, and one with a byte more has bytes left.
    let messages = messages();
    let mut kinds: Vec<u8> = Vec::new();
    for message in &messages {
        let bytes = message_bytes::<ToyEngine>(message);
        kinds.push(bytes[0]);
        assert_eq!(message_of::<ToyEngine>(&bytes).as_ref(), Some(message));
        for end in 0..bytes.len() {
            assert_eq!(message_of::<ToyEngine>(&bytes[..end]), None, "{message:?}");
        }
        assert_eq!(message_of::<ToyEngine>(&[&bytes[..], &[0]].concat()), None);
    }
    kinds.dedup();
    assert_eq!(kinds, (0..=18).collect::<Vec<u8>>());

    // A kind, a member, a lane or a yes and no that does not exist, and a list said to be longer than any
    // memory with nothing in it.
    let claims_ask = |member: u8, lane: u8| [&[13, member, lane][..], &[0; 40]].concat();
    assert!(message_of::<ToyEngine>(&claims_ask(63, 1)).is_some());
    for bytes in [
        vec![19],
        claims_ask(64, 1),
        claims_ask(63, 2),
        vec![0, 1, 2],
        vec![4, 255, 255, 255, 255],
    ] {
        assert_eq!(message_of::<ToyEngine>(&bytes), None, "{bytes:?}");
    }
}
