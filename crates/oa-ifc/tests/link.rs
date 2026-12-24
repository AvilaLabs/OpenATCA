//! The link: opening, losing it, the exchanges, their time-outs and retries, the acknowledged
//! state and what the link does with what the neighbour sends (OA-IFC-007 to OA-IFC-017).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_ifc::link::{
    ALIVE_IDLE_MS, ALIVE_MISSES, ALIVE_REPLY_MS, DETECT_BOUND_MS, OPEN_RETRY_MS, OPEN_TRIES,
    PENDING_CAP, PLAN_REPLY_MS, POINT_OUT_REPLY_MS, REOPEN_MS, RETRIES, TRANSFER_REPLY_MS,
};
use oa_ifc::{
    generation, AckState, Answer, AnswerError, Body, Event, FailCause, Generation, Header, Held,
    Holder, Kind, Link, LinkConfig, LinkState, LossCause, Message, Outbox, RejectReason, Reply,
    SendError,
};

// The loss is found at 15 s: inside the 60 s of NAS-IC-82422100 3.2.2.2.
const _: () = assert!(15_000 <= DETECT_BOUND_MS);

fn cfg() -> LinkConfig {
    LinkConfig::standard(US, THEM)
}

fn from_peer(number: u16, reference: Option<u16>, body: Body) -> Vec<u8> {
    bytes(&Message {
        header: Header {
            from: THEM,
            to: US,
            number,
            reference,
            from_generation: gen(0),
            to_generation: Some(gen(0)),
        },
        body,
    })
}

/// A frame of the neighbour's connection `theirs`, written to our connection `ours`.
fn across(
    theirs: Generation,
    ours: Option<Generation>,
    number: u16,
    reference: Option<u16>,
    body: Body,
) -> Vec<u8> {
    bytes(&Message {
        header: Header {
            from: THEM,
            to: US,
            number,
            reference,
            from_generation: theirs,
            to_generation: ours,
        },
        body,
    })
}

/// A probe of the neighbour that shows it has heard our message `number`.
fn heartbeat(number: u16) -> Vec<u8> {
    from_peer(
        1,
        None,
        Body::Alive {
            heard: Some(number),
        },
    )
}

/// An answer to a probe.
fn alive() -> Body {
    Body::Ack {
        state: AckState::Alive,
        routed: None,
        id: None,
    }
}

fn sent(out: &Outbox) -> Vec<Message> {
    out.messages().copied().collect()
}

/// A link that has been opened and answered at time 0.
fn up() -> Link {
    let mut link = Link::new(cfg());
    let mut out = Outbox::new();
    link.open(0, &mut out);
    let n = sent(&out)[0].header.number;
    out.clear();
    link.receive(0, &from_peer(0, Some(n), Body::LinkAnswer), &mut out);
    assert_eq!(link.state(), LinkState::Up);
    link
}

fn ack_for(m: &Message) -> Vec<u8> {
    let state = m.body.kind().expected_ack().unwrap();
    let routed = m
        .body
        .target()
        .filter(|_| matches!(m.body.kind(), Kind::HandoffInitiate | Kind::PointOutRequest));
    let id = m.body.handoff();
    from_peer(9, Some(m.header.number), Body::Ack { state, routed, id })
}

// REQ: OA-IFC-007
#[test]
fn only_an_answer_that_names_our_request_brings_the_link_up() {
    let mut link = Link::new(cfg());
    let mut out = Outbox::new();
    // Before it is asked to open, the link takes nothing.
    link.receive(
        0,
        &from_peer(1, None, Body::Alive { heard: None }),
        &mut out,
    );
    assert_eq!(
        (link.counters.ignored_not_up, out.messages().count()),
        (1, 0)
    );
    link.open(10, &mut out);
    assert_eq!(link.state(), LinkState::Opening);
    let lnq = sent(&out);
    assert_eq!(lnq.len(), 1);
    assert_eq!(lnq[0].body, Body::LinkRequest);
    assert_eq!((lnq[0].header.from, lnq[0].header.to), (US, THEM));
    out.clear();
    link.open(11, &mut out);
    assert_eq!(
        out.messages().count(),
        0,
        "asking again while opening sends nothing"
    );
    // An answer to another number does nothing.
    let n = lnq[0].header.number;
    link.receive(
        12,
        &from_peer(0, Some((n + 1) % 1000), Body::LinkAnswer),
        &mut out,
    );
    assert_eq!(link.state(), LinkState::Opening);
    assert_eq!(link.counters.unmatched_replies, 1);
    // Another message is ignored: the link is not up (NAS-IC-21009205 B.1.6).
    link.receive(
        13,
        &from_peer(2, None, Body::Alive { heard: None }),
        &mut out,
    );
    assert_eq!(link.state(), LinkState::Opening);
    assert_eq!(link.counters.ignored_not_up, 2);
    assert_eq!(out.messages().count(), 0);
    link.receive(14, &from_peer(0, Some(n), Body::LinkAnswer), &mut out);
    assert_eq!(link.state(), LinkState::Up);
    assert_eq!(out.events(), [Event::LinkUp]);
    assert_eq!(link.counters.opened, 1);
}

// REQ: OA-IFC-007
#[test]
fn a_request_to_open_from_the_neighbour_is_answered() {
    let mut link = Link::new(cfg());
    let mut out = Outbox::new();
    let ask = across(gen(0), None, 4, None, Body::LinkRequest);
    link.receive(0, &ask, &mut out);
    assert_eq!(link.state(), LinkState::Inactive);
    assert_eq!(
        out.messages().count(),
        0,
        "a link not asked to open does not answer"
    );
    link.open(0, &mut out);
    out.clear();
    link.receive(1, &ask, &mut out);
    let answer = sent(&out);
    assert_eq!(answer.len(), 1);
    assert_eq!(answer[0].body, Body::LinkAnswer);
    assert_eq!(answer[0].header.reference, Some(4));
    assert_eq!(
        link.state(),
        LinkState::Opening,
        "it stays as it was until its own request is answered"
    );
    // The same request again while up is answered again and changes nothing.
    let mut link = up();
    out.clear();
    link.receive(5, &ask, &mut out);
    assert_eq!(sent(&out)[0].body, Body::LinkAnswer);
    assert_eq!(link.state(), LinkState::Up);
    assert_eq!(link.counters.lost, 0);
}

// REQ: OA-IFC-027
#[test]
fn a_neighbour_that_lost_the_link_or_started_again_loses_ours_too_and_old_frames_are_not_taken() {
    for (theirs, cause, restarts) in [
        (gen(1), LossCause::PeerLost, 0),
        (generation(2, 0), LossCause::Restarted, 1),
    ] {
        let mut link = up();
        let mut out = Outbox::new();
        link.receive(5, &from_peer(7, None, handoff(dlh(), "42")), &mut out);
        link.send(5, None, point_out(dlh(), "42"), &mut out)
            .unwrap();
        out.clear();
        link.receive(
            6,
            &across(theirs, None, 0, None, Body::LinkRequest),
            &mut out,
        );
        assert_eq!(out.events()[0], Event::LinkLost(cause));
        assert_eq!(link.state(), LinkState::Lost, "{cause:?}");
        assert_eq!(link.pending_count(), 0, "what waited has failed");
        assert_eq!(link.counters.peer_restarts, restarts);
        assert_eq!(link.generation(), gen(1), "ours moves on as well");
        let kinds: Vec<Body> = sent(&out).iter().map(|m| m.body).collect();
        assert_eq!(kinds, [Body::LinkRequest, Body::LinkAnswer]);
        let lnq = sent(&out)[0].header.number;
        out.clear();
        link.receive(
            7,
            &across(theirs, Some(gen(1)), 1, Some(lnq), Body::LinkAnswer),
            &mut out,
        );
        assert_eq!(link.state(), LinkState::Up);
        // Number 7 of the new connection is new; a frame of the old one is not taken.
        out.clear();
        link.receive(8, &from_peer(8, None, handoff(dlh(), "42")), &mut out);
        link.receive(8, &from_peer(1, None, Body::LinkRequest), &mut out);
        assert!(out.events().is_empty(), "{cause:?}");
        assert_eq!(out.messages().count(), 0);
        assert_eq!(link.counters.earlier_connection, 2);
        link.receive(
            9,
            &across(theirs, Some(gen(1)), 7, None, handoff(dlh(), "42")),
            &mut out,
        );
        assert_eq!(out.events().len(), 1);
        assert_eq!(link.counters.duplicates, 0);
    }
}

// REQ: OA-IFC-027
#[test]
fn a_neighbour_that_asks_to_open_again_under_the_number_of_an_open_link_has_started_again() {
    let mut link = up();
    let mut out = Outbox::new();
    // A probe is what only an open link sends.
    link.receive(
        1,
        &from_peer(1, None, Body::Alive { heard: None }),
        &mut out,
    );
    link.send(2, None, handoff(dlh(), "42"), &mut out).unwrap();
    out.clear();
    link.receive(
        3,
        &across(gen(0), None, 0, None, Body::LinkRequest),
        &mut out,
    );
    assert_eq!(out.events()[0], Event::LinkLost(LossCause::Restarted));
    assert_eq!(link.state(), LinkState::Lost);
    assert_eq!(link.pending_count(), 0);
    assert_eq!(link.counters.peer_restarts, 1);
    assert_eq!(link.generation(), gen(1));
}

// REQ: OA-IFC-016, OA-IFC-027
#[test]
fn a_number_used_again_for_another_message_is_a_new_request() {
    let mut link = up();
    let mut out = Outbox::new();
    link.receive(1, &from_peer(5, None, handoff(dlh(), "42")), &mut out);
    link.answer(5, Answer::Reject(RejectReason::UnknownFlight), &mut out)
        .unwrap();
    out.clear();
    link.receive(2, &from_peer(5, None, handoff(dlh(), "43")), &mut out);
    assert_eq!(
        out.messages().count(),
        0,
        "the kept answer is not its answer"
    );
    assert!(matches!(out.events(), [Event::Request(_)]));
    assert_eq!(link.counters.duplicates, 0);
}

// REQ: OA-IFC-029
#[test]
fn a_link_that_hears_but_is_not_heard_is_lost_within_the_same_bound() {
    // The neighbour's probes arrive; they say nothing of ours, or name one heard long ago (our
    // request to open). Neither shows that it hears us now.
    for heard in [None, Some(0)] {
        let mut link = up();
        let mut out = Outbox::new();
        let mut lost_at = None;
        for at in (1_000..=20_000).step_by(1_000) {
            out.clear();
            link.receive(at, &from_peer(1, None, Body::Alive { heard }), &mut out);
            link.tick(at, &mut out);
            if link.state() == LinkState::Lost {
                lost_at = Some(at);
                break;
            }
        }
        assert_eq!(lost_at, Some(15_000), "{heard:?}");
    }
}

// REQ: OA-IFC-007
#[test]
fn a_message_for_another_unit_or_from_another_is_dropped_and_counted() {
    let mut link = up();
    let mut out = Outbox::new();
    for (from, to) in [(*b"KZXX", US), (THEM, *b"KZXX"), (US, THEM)] {
        let m = Message {
            header: Header {
                from,
                to,
                number: 3,
                reference: None,
                from_generation: gen(0),
                to_generation: Some(gen(0)),
            },
            body: Body::Alive { heard: None },
        };
        link.receive(1, &bytes(&m), &mut out);
    }
    assert_eq!(link.counters.misaddressed, 3);
    assert_eq!(out.messages().count(), 0);
    assert!(out.events().is_empty());
}

// REQ: OA-IFC-008
#[test]
fn an_unanswered_request_to_open_is_sent_three_times_then_the_link_is_lost_and_asks_again() {
    assert_eq!((OPEN_RETRY_MS, OPEN_TRIES, REOPEN_MS), (5_000, 3, 10_000));
    let mut link = Link::new(cfg());
    let mut out = Outbox::new();
    link.open(0, &mut out);
    let first = sent(&out)[0];
    for (at, resent) in [
        (4_999, false),
        (5_000, true),
        (9_999, false),
        (10_000, true),
        (14_999, false),
    ] {
        out.clear();
        link.tick(at, &mut out);
        assert_eq!(out.messages().count(), usize::from(resent), "at {at}");
        if resent {
            assert_eq!(sent(&out)[0], first, "the same number and the same bytes");
        }
        assert_eq!(link.state(), LinkState::Opening, "at {at}");
    }
    out.clear();
    link.tick(15_000, &mut out);
    assert_eq!(link.state(), LinkState::Lost);
    assert_eq!(out.events(), [Event::LinkLost(LossCause::OpenFailed)]);
    assert_eq!(link.counters.lost, 1);
    assert_eq!(sent(&out).len(), 1, "a lost link asks again at once");
    for (at, resent) in [
        (24_999, false),
        (25_000, true),
        (34_999, false),
        (35_000, true),
    ] {
        out.clear();
        link.tick(at, &mut out);
        assert_eq!(out.messages().count(), usize::from(resent), "at {at}");
        assert_eq!(link.state(), LinkState::Lost);
    }
    // The answer brings it up again.
    let n = sent(&out)[0].header.number;
    out.clear();
    link.receive(
        35_100,
        &across(gen(0), Some(gen(1)), 0, Some(n), Body::LinkAnswer),
        &mut out,
    );
    assert_eq!(link.state(), LinkState::Up);
    assert_eq!(link.counters.opened, 1);
}

// REQ: OA-IFC-009
#[test]
fn a_silent_neighbour_is_probed_after_five_seconds_and_lost_after_two_probes_go_unanswered() {
    assert_eq!(
        (ALIVE_IDLE_MS, ALIVE_REPLY_MS, ALIVE_MISSES),
        (5_000, 5_000, 2)
    );
    let mut link = up();
    let mut out = Outbox::new();
    link.tick(4_999, &mut out);
    assert_eq!(out.messages().count(), 0);
    link.tick(5_000, &mut out);
    assert_eq!(
        sent(&out).iter().map(|m| m.body).collect::<Vec<_>>(),
        [Body::Alive { heard: None }]
    );
    out.clear();
    link.tick(9_999, &mut out);
    assert_eq!(out.messages().count(), 0);
    link.tick(10_000, &mut out);
    assert_eq!(
        sent(&out).iter().map(|m| m.body).collect::<Vec<_>>(),
        [Body::Alive { heard: None }],
        "a second probe"
    );
    assert_eq!(link.state(), LinkState::Up);
    out.clear();
    link.tick(14_999, &mut out);
    assert_eq!(link.state(), LinkState::Up);
    link.tick(15_000, &mut out);
    assert_eq!(link.state(), LinkState::Lost);
    assert!(out.events().contains(&Event::LinkLost(LossCause::Silent)));
    assert_eq!(DETECT_BOUND_MS, 60_000);
}

// REQ: OA-IFC-009
#[test]
fn an_answer_to_a_probe_keeps_the_link_and_a_probe_of_the_neighbour_is_answered_at_once() {
    let mut link = up();
    let mut out = Outbox::new();
    link.receive(
        4_000,
        &from_peer(1, None, Body::Alive { heard: None }),
        &mut out,
    );
    let answered = sent(&out);
    assert_eq!(answered.len(), 1);
    assert_eq!(answered[0].body, alive());
    assert_eq!(answered[0].header.reference, Some(1));
    out.clear();
    link.tick(4_999, &mut out);
    assert_eq!(out.messages().count(), 0);
    // Hearing it is no sign that it hears us: the probe goes five seconds after the last sign.
    link.tick(5_000, &mut out);
    let probe = sent(&out);
    assert_eq!(probe.len(), 1);
    assert_eq!(probe[0].body, Body::Alive { heard: Some(1) });
    out.clear();
    link.receive(
        5_100,
        &from_peer(2, Some(probe[0].header.number), alive()),
        &mut out,
    );
    link.tick(10_099, &mut out);
    assert_eq!(out.messages().count(), 0);
    link.tick(10_100, &mut out);
    assert_eq!(
        sent(&out).len(),
        1,
        "the next probe is five seconds after the answer"
    );
    assert_eq!(link.state(), LinkState::Up);
}

// REQ: OA-IFC-010
#[test]
fn an_exchange_is_sent_only_on_a_link_that_is_up_and_each_refusal_has_its_name() {
    let mut link = Link::new(cfg());
    let mut out = Outbox::new();
    assert_eq!(
        link.send(0, None, handoff(dlh(), "42"), &mut out),
        Err(SendError::NotUp)
    );
    link.open(0, &mut out);
    assert_eq!(
        link.send(0, None, handoff(dlh(), "42"), &mut out),
        Err(SendError::NotUp)
    );
    let mut link = up();
    out.clear();
    assert_eq!(
        link.send(
            0,
            None,
            Body::Ack {
                state: AckState::Alive,
                routed: None,
                id: None
            },
            &mut out
        ),
        Err(SendError::NotAnExchange)
    );
    assert_eq!(
        link.send(0, None, Body::Alive { heard: None }, &mut out),
        Err(SendError::NotAnExchange)
    );
    // An accept needs the reference of the handoff it answers.
    let accept = Body::HandoffAccept {
        flight: dlh(),
        id: id(),
        by: target("42"),
    };
    assert_eq!(
        link.send(0, None, accept, &mut out),
        Err(SendError::Invalid)
    );
    assert_eq!(
        link.send(0, Some(1000), accept, &mut out),
        Err(SendError::Invalid)
    );
    assert_eq!(
        link.send(0, Some(3), handoff(dlh(), "42"), &mut out)
            .map(|_| ()),
        Ok(())
    );
    assert_eq!(
        link.send(0, None, handoff(dlh(), "42"), &mut out),
        Err(SendError::AlreadyOpen)
    );
    assert_eq!(
        link.send(0, None, point_out(dlh(), "42"), &mut out)
            .map(|_| ()),
        Ok(()),
        "another kind"
    );
    assert_eq!(
        link.send(0, None, handoff(flight("BAW1", 0o1200), "42"), &mut out)
            .map(|_| ()),
        Ok(()),
        "another flight"
    );
    assert_eq!(link.counters.exchanges_sent, 3);
}

// REQ: OA-IFC-010
#[test]
fn the_exchange_table_holds_thirty_two_and_the_thirty_third_is_refused() {
    assert_eq!(PENDING_CAP, 32);
    let mut link = up();
    let mut out = Outbox::new();
    for i in 0..PENDING_CAP {
        let f = flight(&format!("AB{i}"), 0);
        link.send(0, None, handoff(f, "42"), &mut out).unwrap();
    }
    assert_eq!(link.pending_count(), 32);
    let f = flight("AB99", 0);
    assert_eq!(
        link.send(0, None, handoff(f, "42"), &mut out),
        Err(SendError::TableFull)
    );
    assert_eq!(link.counters.pending_full, 1);
    assert_eq!(link.pending_count(), 32, "nothing is dropped to make room");
}

// REQ: OA-IFC-010
#[test]
fn message_numbers_count_up_and_come_round_to_000_after_999() {
    let mut link = up();
    let mut out = Outbox::new();
    let mut numbers = Vec::new();
    for i in 0..1005u32 {
        out.clear();
        let f = flight("NUM1", 0);
        let n = link.send(0, None, point_out(f, "00"), &mut out).unwrap();
        numbers.push(n);
        let _ = i;
        let ack = ack_for(&sent(&out)[0]);
        out.clear();
        link.receive(0, &ack, &mut out);
    }
    // The link took one number to open; the sends follow it.
    assert_eq!(numbers[0], 1);
    assert!(numbers.windows(2).take(997).all(|w| w[1] == w[0] + 1));
    assert_eq!(numbers[998], 999);
    assert_eq!(numbers[999], 0);
    assert_eq!(numbers[1000], 1);
}

// REQ: OA-IFC-011
#[test]
fn each_kind_waits_its_own_time_for_an_answer_and_sends_again_at_the_limit_not_before() {
    assert_eq!(
        (TRANSFER_REPLY_MS, PLAN_REPLY_MS, POINT_OUT_REPLY_MS),
        (6_000, 60_000, 6_000)
    );
    let f = dlh();
    let t = target("42");
    let plan = Body::Plan {
        flight: f,
        aircraft: *b"B738",
        boundary_fix: *b"BUNTS",
        estimate_min: 100,
        level_100ft: 350,
        route: oa_ifc::Route::new(b"A.B").unwrap(),
    };
    let cases: [(Body, i64); 8] = [
        (plan, 60_000),
        (handoff(f, "42"), 6_000),
        (
            Body::HandoffAccept {
                flight: f,
                id: id(),
                by: t,
            },
            6_000,
        ),
        (
            Body::HandoffRetract {
                flight: f,
                id: id(),
                from: t,
            },
            6_000,
        ),
        (point_out(f, "42"), 6_000),
        (Body::PointOutApprove { flight: f, by: t }, 6_000),
        (Body::PointOutRefuse { flight: f, by: t }, 6_000),
        (Body::PointOutCancel { flight: f }, 6_000),
    ];
    for (body, wait) in cases {
        let mut link = up();
        let mut out = Outbox::new();
        let reference = match body.kind().reference_rule() {
            oa_ifc::message::RefRule::Required => Some(9),
            _ => None,
        };
        link.send(1_000, reference, body, &mut out).unwrap();
        let first = sent(&out)[0];
        out.clear();
        // Keep the link heard from so that only the exchange is timed.
        link.receive(1_000 + wait - 1, &heartbeat(first.header.number), &mut out);
        out.clear();
        link.tick(1_000 + wait - 1, &mut out);
        assert_eq!(
            out.messages().count(),
            0,
            "{:?} one millisecond early",
            body.kind()
        );
        link.tick(1_000 + wait, &mut out);
        assert_eq!(
            sent(&out),
            [first],
            "{:?} at {wait}: sent again, the same number",
            body.kind()
        );
        assert_eq!(link.counters.retransmissions, 1);
    }
}

// REQ: OA-IFC-012
#[test]
fn a_message_is_sent_again_twice_and_then_fails_with_no_answer() {
    assert_eq!(RETRIES, 2);
    let mut link = up();
    let mut out = Outbox::new();
    let n = link.send(0, None, handoff(dlh(), "42"), &mut out).unwrap();
    let first = sent(&out)[0];
    let mut count = 1;
    for at in [5_000, 6_000, 11_999, 12_000, 17_999] {
        out.clear();
        link.receive(at, &heartbeat(n), &mut out);
        out.clear();
        link.tick(at, &mut out);
        for m in out.messages() {
            if m.body.kind() == Kind::HandoffInitiate {
                assert_eq!(*m, first);
                count += 1;
            }
        }
        assert!(out.events().is_empty(), "at {at}");
    }
    assert_eq!(count, 3, "the first send and two more");
    out.clear();
    link.tick(18_000, &mut out);
    assert_eq!(
        out.events(),
        [Event::Failed {
            number: n,
            kind: Kind::HandoffInitiate,
            flight: dlh(),
            cause: FailCause::NoAnswer
        }]
    );
    assert_eq!(link.counters.retransmissions, 2);
    assert_eq!(link.counters.exchanges_failed_no_answer, 1);
    assert_eq!(link.pending_count(), 0);
    // The exchange can be opened again, and the late answer to the old one is nobody's.
    out.clear();
    let before = link.counters.unmatched_replies;
    link.receive(
        18_001,
        &from_peer(
            1,
            Some(n),
            Body::Ack {
                state: AckState::HandoffOffered,
                routed: Some(target("42")),
                id: Some(id()),
            },
        ),
        &mut out,
    );
    assert_eq!(link.counters.unmatched_replies, before + 1);
    assert!(out.events().is_empty());
    assert!(link
        .send(18_002, None, handoff(dlh(), "42"), &mut out)
        .is_ok());
}

// REQ: OA-IFC-013
#[test]
fn an_answer_is_matched_by_the_number_it_names_and_by_nothing_else() {
    let mut link = up();
    let mut out = Outbox::new();
    let a = link.send(0, None, handoff(dlh(), "42"), &mut out).unwrap();
    let b = link
        .send(0, None, point_out(flight("BAW1", 0o1200), "42"), &mut out)
        .unwrap();
    out.clear();
    // The last moment an answer is taken is the one before the first resend.
    link.receive(
        5_999,
        &from_peer(
            1,
            Some(b),
            Body::Reject {
                reason: RejectReason::UnknownFlight,
                id: None,
            },
        ),
        &mut out,
    );
    assert_eq!(
        out.events(),
        [Event::Answered {
            number: b,
            kind: Kind::PointOutRequest,
            flight: flight("BAW1", 0o1200),
            reply: Reply::Reject(RejectReason::UnknownFlight),
        }]
    );
    assert_eq!(link.counters.exchanges_rejected, 1);
    assert_eq!(link.pending_count(), 1, "the other exchange still waits");
    out.clear();
    link.receive(
        5_999,
        &from_peer(
            2,
            Some(b),
            Body::Reject {
                reason: RejectReason::Format,
                id: None,
            },
        ),
        &mut out,
    );
    link.receive(
        5_999,
        &from_peer(
            3,
            Some(999),
            Body::Reject {
                reason: RejectReason::Format,
                id: None,
            },
        ),
        &mut out,
    );
    assert_eq!(
        link.counters.unmatched_replies, 2,
        "a second answer and one to no exchange"
    );
    assert!(out.events().is_empty());
    link.receive(
        5_999,
        &from_peer(
            4,
            Some(a),
            Body::Ack {
                state: AckState::HandoffOffered,
                routed: Some(target("42")),
                id: Some(id()),
            },
        ),
        &mut out,
    );
    assert_eq!(link.counters.exchanges_acknowledged, 1);
    assert_eq!(link.pending_count(), 0);
}

fn differs(sent_body: Body, state: AckState, routed: Option<oa_ifc::Target>) -> bool {
    let mut link = up();
    let mut out = Outbox::new();
    let reference = match sent_body.kind().reference_rule() {
        oa_ifc::message::RefRule::Required => Some(1),
        _ => None,
    };
    let n = link.send(0, reference, sent_body, &mut out).unwrap();
    out.clear();
    link.receive(
        1,
        &from_peer(
            1,
            Some(n),
            Body::Ack {
                state,
                routed,
                id: sent_body.handoff(),
            },
        ),
        &mut out,
    );
    let Event::Answered {
        reply: Reply::Ack { differs, .. },
        ..
    } = out.events()[0]
    else {
        panic!("answered")
    };
    assert_eq!(
        link.counters.coordination_peer_state_differs,
        u64::from(differs)
    );
    differs
}

// REQ: OA-IFC-014
#[test]
fn an_acknowledgement_that_states_another_picture_is_counted_once_for_the_exchange() {
    let f = dlh();
    let t42 = target("42");
    let kzdc = |s: &str| Some(target(s));
    // A handoff asked of sector 42.
    assert!(!differs(
        handoff(f, "42"),
        AckState::HandoffOffered,
        kzdc("42")
    ));
    assert!(
        differs(handoff(f, "42"), AckState::HandoffOffered, kzdc("43")),
        "another sector"
    );
    assert!(
        differs(handoff(f, "42"), AckState::HandoffOffered, None),
        "routed nowhere"
    );
    assert!(
        differs(
            handoff(f, "42"),
            AckState::HandoffOffered,
            Some(oa_ifc::Target {
                unit: *b"KZXX",
                sector: *b"42"
            })
        ),
        "another facility"
    );
    assert!(
        differs(handoff(f, "42"), AckState::PlanHeld, kzdc("42")),
        "another state"
    );
    // Asked of no sector (00), the receiver chooses: any sector is the answer, and none is not.
    assert!(!differs(
        handoff(f, "00"),
        AckState::HandoffOffered,
        kzdc("A1")
    ));
    assert!(differs(handoff(f, "00"), AckState::HandoffOffered, None));
    assert!(differs(
        handoff(f, "00"),
        AckState::HandoffOffered,
        Some(oa_ifc::Target {
            unit: *b"KZXX",
            sector: *b"A1"
        })
    ));
    // The same for a point-out.
    assert!(!differs(
        point_out(f, "42"),
        AckState::PointOutOpen,
        kzdc("42")
    ));
    assert!(differs(
        point_out(f, "42"),
        AckState::HandoffOffered,
        kzdc("42")
    ));
    assert!(differs(
        point_out(f, "42"),
        AckState::PointOutOpen,
        kzdc("17")
    ));
    // The others state only their state; a sector they did not ask for is not read.
    let accept = Body::HandoffAccept {
        flight: f,
        id: id(),
        by: t42,
    };
    assert!(!differs(accept, AckState::HandoffAccepted, None));
    assert!(!differs(accept, AckState::HandoffAccepted, kzdc("99")));
    assert!(differs(accept, AckState::HandoffOffered, None));
    assert!(differs(
        Body::PointOutCancel { flight: f },
        AckState::PointOutOpen,
        None
    ));
    assert!(!differs(
        Body::PointOutCancel { flight: f },
        AckState::PointOutCancelled,
        None
    ));
}

// REQ: OA-IFC-014
#[test]
fn a_state_and_a_route_both_wrong_are_one_count_and_a_refusal_is_none() {
    let mut link = up();
    let mut out = Outbox::new();
    let a = link.send(0, None, handoff(dlh(), "42"), &mut out).unwrap();
    let b = link
        .send(0, None, point_out(dlh(), "42"), &mut out)
        .unwrap();
    out.clear();
    link.receive(
        1,
        &from_peer(
            1,
            Some(a),
            Body::Ack {
                state: AckState::Alive,
                routed: Some(target("43")),
                id: Some(id()),
            },
        ),
        &mut out,
    );
    assert_eq!(link.counters.coordination_peer_state_differs, 1);
    link.receive(
        1,
        &from_peer(
            2,
            Some(b),
            Body::Reject {
                reason: RejectReason::NotAccepting,
                id: None,
            },
        ),
        &mut out,
    );
    assert_eq!(
        link.counters.coordination_peer_state_differs, 1,
        "a refusal states no picture"
    );
}

// REQ: OA-IFC-015
#[test]
fn losing_the_link_fails_every_waiting_exchange_at_once_and_none_is_sent_again() {
    let mut link = up();
    let mut out = Outbox::new();
    let a = link.send(0, None, handoff(dlh(), "42"), &mut out).unwrap();
    let b = link
        .send(0, None, point_out(flight("BAW1", 0o1200), "42"), &mut out)
        .unwrap();
    let c = link
        .send(0, None, point_out(flight("UAL2", 0o1300), "42"), &mut out)
        .unwrap();
    out.clear();
    link.tick(5_000, &mut out);
    out.clear();
    link.tick(10_000, &mut out);
    out.clear();
    link.tick(15_000, &mut out);
    let events = out.events();
    assert_eq!(events[0], Event::LinkLost(LossCause::Silent));
    let failed: Vec<u16> = events
        .iter()
        .filter_map(|e| match e {
            Event::Failed {
                number,
                cause: FailCause::LinkLost,
                ..
            } => Some(*number),
            _ => None,
        })
        .collect();
    assert_eq!(failed, [a, b, c]);
    assert_eq!(link.pending_count(), 0);
    assert_eq!(link.counters.exchanges_failed_link_lost, 3);
    let resent = link.counters.retransmissions;
    assert_eq!(
        resent, 3,
        "each was sent again once, at the tick of 10 s, before the loss"
    );
    out.clear();
    link.tick(22_000, &mut out);
    assert_eq!(
        link.counters.retransmissions, resent,
        "none is sent again after it"
    );
    assert!(
        sent(&out).iter().all(|m| m.body == Body::LinkRequest),
        "only asks to open"
    );
    assert_eq!(
        link.send(22_000, None, handoff(dlh(), "42"), &mut out),
        Err(SendError::NotUp)
    );
}

// REQ: OA-IFC-015
#[test]
fn closing_the_link_ends_the_waiting_exchanges_as_closed_and_forgets_the_kept_answers() {
    let mut link = up();
    let mut out = Outbox::new();
    let a = link.send(0, None, handoff(dlh(), "42"), &mut out).unwrap();
    link.receive(
        1,
        &from_peer(5, None, point_out(flight("BAW1", 0o1200), "42")),
        &mut out,
    );
    out.clear();
    link.close(&mut out);
    assert_eq!(link.state(), LinkState::Inactive);
    assert_eq!(
        out.events(),
        [Event::Failed {
            number: a,
            kind: Kind::HandoffInitiate,
            flight: dlh(),
            cause: FailCause::Closed
        }]
    );
    assert_eq!(link.counters.lost, 0);
    assert_eq!(link.counters.exchanges_failed_link_lost, 0);
    link.close(&mut out);
    assert_eq!(
        out.events().len(),
        1,
        "closing a closed link says nothing more"
    );
    assert_eq!(
        link.answer(5, Answer::Reject(RejectReason::Format), &mut out),
        Err(AnswerError::NotUp)
    );
}

// REQ: OA-IFC-016
#[test]
fn a_request_is_given_once_answered_once_and_a_repeat_gets_the_same_answer_again() {
    let mut link = up();
    let mut out = Outbox::new();
    let request = from_peer(5, None, handoff(dlh(), "42"));
    link.receive(1, &request, &mut out);
    let Event::Request(m) = out.events()[0] else {
        panic!("request")
    };
    assert_eq!(m.header.number, 5);
    assert_eq!(link.counters.requests_received, 1);
    // A repeat before the answer is not given again and gets nothing.
    out.clear();
    link.receive(2, &request, &mut out);
    assert!(out.events().is_empty());
    assert_eq!(out.messages().count(), 0);
    assert_eq!(link.counters.duplicates, 1);
    let answer = Answer::Ack {
        state: AckState::HandoffOffered,
        routed: Some(target("42")),
    };
    assert_eq!(
        link.answer(77, answer, &mut out),
        Err(AnswerError::NoSuchRequest)
    );
    link.answer(5, answer, &mut out).unwrap();
    let first = sent(&out);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].header.reference, Some(5));
    assert_eq!(
        link.answer(5, answer, &mut out),
        Err(AnswerError::NoSuchRequest),
        "answered once"
    );
    out.clear();
    link.receive(3, &request, &mut out);
    assert!(
        out.events().is_empty(),
        "not given to the application again"
    );
    assert_eq!(sent(&out), first, "the answer is sent again, the same");
    assert_eq!(link.counters.duplicates, 2);
    assert_eq!(link.counters.requests_received, 1);
    assert_eq!(link.counters.requests_answered, 1);
}

// REQ: OA-IFC-016
#[test]
fn thirty_two_unanswered_requests_fill_the_table_and_the_next_is_refused_for_room() {
    let mut link = up();
    let mut out = Outbox::new();
    for i in 0..32u16 {
        link.receive(
            1,
            &from_peer(i, None, handoff(flight(&format!("AB{i}"), 0), "42")),
            &mut out,
        );
    }
    assert_eq!(link.counters.requests_received, 32);
    out.clear();
    link.receive(
        1,
        &from_peer(32, None, handoff(flight("AB32", 0), "42")),
        &mut out,
    );
    assert_eq!(
        sent(&out)
            .iter()
            .map(|m| (m.body, m.header.reference))
            .collect::<Vec<_>>(),
        [(
            Body::Reject {
                reason: RejectReason::TableFull,
                id: Some(id())
            },
            Some(32)
        )]
    );
    assert_eq!(link.counters.inbound_full, 1);
    assert!(matches!(out.events(), [Event::NoRoom { .. }]));
}

// REQ: OA-IFC-016
#[test]
fn when_the_table_is_full_of_answered_requests_the_oldest_is_the_one_forgotten() {
    let mut link = up();
    let mut out = Outbox::new();
    for i in 0..32u16 {
        link.receive(
            1,
            &from_peer(i, None, handoff(flight(&format!("AB{i}"), 0), "42")),
            &mut out,
        );
        link.answer(
            i,
            Answer::Ack {
                state: AckState::HandoffOffered,
                routed: Some(target("42")),
            },
            &mut out,
        )
        .unwrap();
    }
    out.clear();
    link.receive(
        2,
        &from_peer(32, None, handoff(flight("AB32", 0), "42")),
        &mut out,
    );
    assert_eq!(out.events().len(), 1, "a new request is taken");
    assert_eq!(link.counters.inbound_full, 0);
    out.clear();
    link.receive(
        3,
        &from_peer(1, None, handoff(flight("AB1", 0), "42")),
        &mut out,
    );
    assert_eq!(
        link.counters.duplicates, 1,
        "the second oldest is still known"
    );
    link.receive(
        3,
        &from_peer(0, None, handoff(flight("AB0", 0), "42")),
        &mut out,
    );
    assert_eq!(
        link.counters.duplicates, 1,
        "the oldest was forgotten and is taken as new"
    );
    assert_eq!(link.counters.requests_received, 34);
}

// REQ: OA-IFC-017
#[test]
fn a_frame_with_a_sound_header_and_an_unreadable_body_is_answered_with_a_refusal() {
    let mut link = up();
    let mut out = Outbox::new();
    link.receive(
        1,
        b"(HOI KZDC KZMP 4294967296 4294967296 010 - DLH499 2543 KMSP KBWI KZDC 1 1 +99000000 -93123456 349 KZDC 42)",
        &mut out,
    );
    assert_eq!(link.counters.bad_frames, 1);
    assert_eq!(
        sent(&out)
            .iter()
            .map(|m| (m.body, m.header.reference))
            .collect::<Vec<_>>(),
        [(
            Body::Reject {
                reason: RejectReason::Format,
                id: None
            },
            Some(10)
        )]
    );
    assert_eq!(link.counters.rejects_sent, 1);
    // No header to answer: counted, not answered.
    out.clear();
    link.receive(2, b"not a message", &mut out);
    link.receive(2, b"(HOI KZDC 1)", &mut out);
    link.receive(
        2,
        b"(HOI KZXX KZMP 4294967296 4294967296 010 - junk)",
        &mut out,
    );
    assert_eq!(link.counters.bad_frames, 4, "one before and three now");
    assert_eq!(
        out.messages().count(),
        0,
        "a header that is not ours is not answered"
    );
    // A link that is not up answers nothing.
    let mut closed = Link::new(cfg());
    closed.receive(
        1,
        b"(HOI KZDC KZMP 4294967296 4294967296 010 - junk)",
        &mut out,
    );
    assert_eq!(closed.counters.ignored_not_up, 1);
    assert_eq!(out.messages().count(), 0);
    let mut opening = Link::new(cfg());
    opening.open(0, &mut out);
    out.clear();
    opening.receive(
        1,
        b"(HOI KZDC KZMP 4294967296 4294967296 010 - junk)",
        &mut out,
    );
    assert_eq!(
        (opening.counters.bad_frames, out.messages().count()),
        (1, 0)
    );
}

// Eight messages fit one call: what does not go keeps its try.
// REQ: OA-IFC-012
#[test]
fn a_message_with_no_room_in_a_call_is_not_counted_as_a_try() {
    let mut link = up();
    let mut out = Outbox::new();
    for n in 0..PENDING_CAP {
        let one = flight(&format!("DLH{n:03}"), n as u16);
        link.send(0, None, handoff(one, "42"), &mut out).unwrap();
        out.clear();
    }
    let mut sent = std::collections::BTreeMap::new();
    for now in 1..40 {
        link.receive(
            now * 1_000,
            &from_peer(1, None, Body::Alive { heard: None }),
            &mut out,
        );
        out.clear();
        link.tick(now * 1_000, &mut out);
        for m in out.messages() {
            if matches!(m.body, Body::HandoffInitiate { .. }) {
                *sent.entry(m.header.number).or_insert(0u32) += 1;
            }
        }
        assert_eq!(out.dropped, 0);
        out.clear();
    }
    assert_eq!(sent.len(), PENDING_CAP);
    let retries = u32::from(LinkConfig::standard(*b"KZMP", *b"KZDC").retries);
    assert!(sent.values().all(|&n| n == retries), "{sent:?}");
}

// REQ: OA-IFC-032
#[test]
fn a_statement_is_outside_the_numbered_exchanges_and_is_given_to_the_caller() {
    let held = Held {
        holder: Holder::Unit(US),
        offer: None,
    };
    let mut out = Outbox::new();
    let mut closed = Link::new(cfg());
    assert_eq!(
        closed.state_held(None, (0, dlh()), 1, held, &mut out),
        Err(SendError::NotUp)
    );
    assert_eq!(sent(&out), []);
    let mut link = up();
    // Its number is its own count's and takes none of the exchanges'.
    let before = link.send(0, None, handoff(dlh(), "42"), &mut out).unwrap();
    out.clear();
    let number = link.state_held(Some(4), (7, dlh()), 1_005, held, &mut out);
    assert_eq!(number, Ok(5));
    let m = sent(&out)[0];
    assert_eq!((m.header.number, m.header.reference), (5, Some(4)));
    out.clear();
    let mut other = dlh();
    other.acid = *b"DLH500\0";
    let after = link.send(0, None, handoff(other, "42"), &mut out).unwrap();
    assert_eq!(after, before + 1);
    assert_eq!(link.counters.statements_sent, 1);
    // One of the neighbour's, with the number of an exchange in progress, ends nothing, and is
    // neither answered nor kept: twice heard is twice given.
    let body = Body::Holding {
        gufi: 7,
        flight: dlh(),
        count: u32::from(before),
        held,
    };
    out.clear();
    for _ in 0..2 {
        link.receive(0, &from_peer(before, Some(before), body), &mut out);
    }
    assert_eq!(sent(&out), []);
    let given = out
        .events()
        .iter()
        .filter(|e| matches!(e, Event::Stated(m) if m.body == body))
        .count();
    assert_eq!((given, out.events().len()), (2, 2));
    assert_eq!(link.counters.statements_received, 2);
    assert_eq!(link.counters.exchanges_acknowledged, 0);
}

// Two starts of the neighbour whose requests to open arrive in the wrong order: the later one, heard
// first, is not refused for good as an earlier start.
// REQ: OA-IFC-027
#[test]
fn two_starts_heard_in_the_wrong_order_do_not_keep_the_link_down() {
    let mut link = up();
    let mut out = Outbox::new();
    let (second, third) = (generation(2, 0), generation(3, 0));
    let ask = |start, number| across(start, None, number, None, Body::LinkRequest);
    for (start, number) in [(third, 1), (second, 1), (third, 2)] {
        out.clear();
        link.receive(0, &ask(start, number), &mut out);
    }
    // The third start asks again and is answered; our own request, answered by it, opens the link.
    assert!(sent(&out).iter().any(|m| m.body == Body::LinkAnswer
        && m.header.reference == Some(2)
        && m.header.to_generation == Some(third)));
    let mut ours = None;
    for ms in 0..=(REOPEN_MS + 1) {
        out.clear();
        link.tick(ms, &mut out);
        ours = sent(&out)
            .into_iter()
            .find(|m| m.body == Body::LinkRequest)
            .or(ours);
    }
    let ours = ours.expect("it asks again").header;
    let answer = across(
        third,
        Some(ours.from_generation),
        3,
        Some(ours.number),
        Body::LinkAnswer,
    );
    link.receive(REOPEN_MS + 1, &answer, &mut out);
    assert_eq!(link.state(), LinkState::Up);
}
