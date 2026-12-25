//! A link written and read goes on as the one written (OA-REG-155): the same messages, events,
//! counters and bytes, in each of its four states.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_field_codec::{CodecError, Dec, Enc};
use oa_ifc::{
    AckState, Answer, Body, Event, Kind, Link, LinkConfig, LinkState, Message, Outbox, RejectReason,
};

/// Where the bytes hold the link's state: after the two names, the start and the times.
const STATE_AT: usize = 71;

fn cfg(session: u32) -> LinkConfig {
    LinkConfig::standard(US, THEM).with_session(session)
}

fn written(link: &Link) -> Vec<u8> {
    let mut enc = Enc::new();
    link.state_encode(&mut enc).unwrap();
    enc.bytes
}

/// `bytes` read into a link made with another start number.
fn read(bytes: &[u8]) -> Result<Link, CodecError> {
    let mut link = Link::new(cfg(99));
    let mut dec = Dec::new(bytes);
    link.state_decode(&mut dec)?;
    dec.finish()?;
    Ok(link)
}

fn sent(out: &Outbox) -> Vec<Message> {
    out.messages().copied().collect()
}

/// Gives each side what the other sends, `us` first, until neither sends.
fn settle(now: i64, us: &mut Link, them: &mut Link, mut from_us: Vec<Message>) {
    while !from_us.is_empty() {
        let mut back = Outbox::new();
        from_us
            .iter()
            .for_each(|m| them.receive(now, &bytes(m), &mut back));
        let mut out = Outbox::new();
        back.messages()
            .for_each(|m| us.receive(now, &bytes(m), &mut out));
        from_us = sent(&out);
    }
}

fn pair(now: i64, us: &mut Link, session: u32) -> Link {
    let mut them = Link::new(LinkConfig::standard(THEM, US).with_session(session));
    let (mut mine, mut theirs) = (Outbox::new(), Outbox::new());
    us.open(now, &mut mine);
    them.open(now, &mut theirs);
    let mut out = Outbox::new();
    theirs
        .messages()
        .for_each(|m| us.receive(now, &bytes(m), &mut out));
    let mut first = sent(&mine);
    first.extend(sent(&out));
    settle(now, us, &mut them, first);
    them
}

/// Up, after the neighbour started again: an exchange of ours sent once more with no answer, a
/// request answered, one not answered, and a probe out. Also the neighbour, and a frame of its
/// first start.
fn busy() -> (Link, Link, Vec<u8>) {
    let mut us = Link::new(cfg(7));
    let mut first = pair(0, &mut us, 1);
    let mut old = Outbox::new();
    first
        .send(10, None, point_out_of_them("BAW11"), &mut old)
        .unwrap();
    let old = bytes(&sent(&old)[0]);
    let mut them = Link::new(LinkConfig::standard(THEM, US).with_session(2));
    let mut out = Outbox::new();
    them.open(100, &mut out);
    let mut back = Outbox::new();
    out.messages()
        .for_each(|m| us.receive(100, &bytes(m), &mut back));
    settle(100, &mut us, &mut them, sent(&back));
    assert_eq!((us.state(), them.state()), (LinkState::Up, LinkState::Up));

    let mut mine = Outbox::new();
    us.send(200, None, handoff(dlh(), "22"), &mut mine).unwrap();
    mine.messages()
        .for_each(|m| them.receive(200, &bytes(m), &mut Outbox::new()));
    for (flight_of, answered) in [("UAL1", true), ("AAL2", false)] {
        let mut theirs = Outbox::new();
        them.send(300, None, point_out_of_them(flight_of), &mut theirs)
            .unwrap();
        let request = sent(&theirs)[0];
        us.receive(300, &bytes(&request), &mut Outbox::new());
        if answered {
            let answer = Answer::Reject(RejectReason::NotAccepting);
            us.answer(request.header.number, answer, &mut Outbox::new())
                .unwrap();
        }
    }
    let mut out = Outbox::new();
    us.tick(6_300, &mut out);
    assert_eq!(us.pending_count(), 1);
    assert_eq!(us.counters.retransmissions, 1);
    assert!(us.counters.peer_restarts > 0);
    assert!(sent(&out).iter().any(|m| m.body.kind() == Kind::Alive));
    (us, them, old)
}

fn point_out_of_them(acid: &str) -> Body {
    point_out(flight(acid, 0o1234), "07")
}

/// Runs `us` and what was read of it side by side for 60 s: the same frames, ticks and answers,
/// the neighbour heard for the first half only.
fn go_on(mut us: Link, mut them: Link, old: &[u8]) {
    let mut other = read(&written(&us)).unwrap();
    assert_eq!(format!("{other:?}"), format!("{us:?}"));
    let mut to_them = Vec::new();
    for step in 0..120 {
        let now = 7_000 + step * 500;
        let mut theirs = Outbox::new();
        to_them
            .drain(..)
            .for_each(|m: Message| them.receive(now, &bytes(&m), &mut theirs));
        them.tick(now, &mut theirs);
        let mut frames: Vec<Vec<u8>> = theirs.messages().map(bytes).collect();
        if step >= 60 {
            frames.clear();
        }
        if step == 3 && !old.is_empty() {
            frames.push(old.to_vec());
        }
        let run = |link: &mut Link| {
            let mut out = Outbox::new();
            frames
                .iter()
                .for_each(|frame| link.receive(now, frame, &mut out));
            if step == 2 {
                link.open(now, &mut out);
                for number in 0..1000 {
                    let ack = Answer::Ack {
                        state: AckState::PointOutOpen,
                        routed: None,
                    };
                    let _ = link.answer(number, ack, &mut out);
                }
            }
            link.tick(now, &mut out);
            (sent(&out), out.events().to_vec())
        };
        let (mine, events): (Vec<Message>, Vec<Event>) = run(&mut us);
        assert_eq!(run(&mut other), (mine.clone(), events), "at {now}");
        assert_eq!(other.counters, us.counters, "at {now}");
        to_them = mine;
    }
    assert_eq!(written(&other), written(&us));
}

// REQ: OA-REG-155
#[test]
fn a_link_read_goes_on_as_the_one_written_in_every_state() {
    let (us, them, old) = busy();
    go_on(us, them, &old);

    let neighbour = || Link::new(LinkConfig::standard(THEM, US));
    let mut inactive = Link::new(cfg(7));
    let them = pair(0, &mut inactive, 1);
    inactive.close(&mut Outbox::new());
    assert_eq!(inactive.state(), LinkState::Inactive);
    go_on(inactive, them, &[]);

    let mut opening = Link::new(cfg(7));
    opening.open(6_000, &mut Outbox::new());
    assert_eq!(opening.state(), LinkState::Opening);
    let mut listening = neighbour();
    listening.open(6_000, &mut Outbox::new());
    go_on(opening, listening, &[]);

    let mut lost = Link::new(cfg(7));
    lost.open(0, &mut Outbox::new());
    for second in 1..=20 {
        lost.tick(second * 1_000, &mut Outbox::new());
    }
    assert_eq!(lost.state(), LinkState::Lost);
    let mut listening = neighbour();
    listening.open(6_000, &mut Outbox::new());
    go_on(lost, listening, &[]);
}

// Derivation: every kind a link keeps, the ten exchanges and the two answers, is kept in its wire
// form; the reader gives back an equal message for each.
// REQ: OA-REG-155
#[test]
fn every_kind_of_message_a_link_holds_comes_back_equal() {
    let mut us = Link::new(cfg(7));
    let mut them = pair(0, &mut us, 1);
    let (flight, id, at) = (dlh(), id(), place());
    let (to, by, from) = (target("22"), target("00"), target("07"));
    let route = oa_ifc::Route::new(b"KMSP.J70.LVZ/KBWI").unwrap();
    let bodies = [
        Body::Plan {
            flight,
            aircraft: *b"A320",
            boundary_fix: *b"LVZ\0\0",
            estimate_min: 1_439,
            level_100ft: 350,
            route,
        },
        Body::HandoffInitiate { flight, id, at, to },
        Body::HandoffAccept { flight, id, by },
        Body::HandoffRetract { flight, id, from },
        Body::HandoffConfirm { flight, id },
        Body::HandoffFail { flight, id },
        Body::PointOutRequest { flight, at, to },
        Body::PointOutApprove { flight, by },
        Body::PointOutRefuse { flight, by },
        Body::PointOutCancel { flight },
    ];
    assert_eq!(
        bodies.len(),
        Kind::ALL.iter().filter(|k| k.is_exchange()).count()
    );
    // Sent by us they wait for an answer; sent by them they are kept, the first two answered.
    for (at, body) in bodies.iter().enumerate() {
        let mut mine = Outbox::new();
        let reference =
            (body.kind().reference_rule() != oa_ifc::message::RefRule::Absent).then_some(5);
        us.send(100, reference, *body, &mut mine).unwrap();
        let mut theirs = Outbox::new();
        them.send(100, reference, *body, &mut theirs).unwrap();
        let request = sent(&theirs)[0];
        us.receive(100, &bytes(&request), &mut Outbox::new());
        let answer = match at {
            0 => Some(Answer::Ack {
                state: AckState::HandoffAccepted,
                routed: Some(target("22")),
            }),
            1 => Some(Answer::Reject(RejectReason::UnknownSector)),
            _ => None,
        };
        if let Some(answer) = answer {
            us.answer(request.header.number, answer, &mut Outbox::new())
                .unwrap();
        }
    }
    assert_eq!(us.pending_count(), bodies.len());
    let other = read(&written(&us)).unwrap();
    assert_eq!(format!("{other:?}"), format!("{us:?}"));
}

// REQ: OA-REG-155
#[test]
fn a_link_that_does_not_fit_is_refused_by_name() {
    let (us, _, _) = busy();
    let bytes_of = written(&us);
    let refused = |bytes: &[u8]| read(bytes).unwrap_err();
    let with = |at: usize, value: u8| {
        let mut bytes = bytes_of.clone();
        bytes[at] = value;
        bytes
    };
    let bad = CodecError::BadValue;
    assert_eq!(refused(&with(4, b'C')), bad("link.ends"));
    assert_eq!(refused(&with(12, 1)), bad("link.times"));
    assert_eq!(
        refused(&with(STATE_AT, 9)),
        CodecError::UnknownTag("link.state", 9)
    );
    assert_eq!(refused(&with(STATE_AT + 2, 4)), bad("link.number"));
    let message = bytes_of.windows(4).position(|w| w == b"(HOI").unwrap();
    assert_eq!(refused(&with(message, b'[')), bad("link.message"));
    assert_eq!(
        refused(&bytes_of[..bytes_of.len() - 1]),
        CodecError::Truncated
    );

    // An answer that has no wire form is not written.
    let mut us = Link::new(cfg(7));
    let mut them = pair(0, &mut us, 1);
    let mut theirs = Outbox::new();
    them.send(100, None, point_out_of_them("UAL1"), &mut theirs)
        .unwrap();
    let request = sent(&theirs)[0];
    us.receive(100, &bytes(&request), &mut Outbox::new());
    let answer = Answer::Ack {
        state: AckState::PointOutOpen,
        routed: Some(target("a?")),
    };
    us.answer(request.header.number, answer, &mut Outbox::new())
        .unwrap();
    assert_eq!(us.state_encode(&mut Enc::new()), Err("link.message"));
}
