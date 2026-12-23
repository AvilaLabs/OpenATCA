//! The simulated neighbour on the link: how it answers, what happens when the wire is cut and
//! what the controller is told when an exchange does not complete (OA-IFC-018 to OA-IFC-021).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_ifc::notice::{exchange_notice, Outcome};
use oa_ifc::sim::{Decision, Mode, SimConfig};
use oa_ifc::{
    AckState, Body, Event, FailCause, Kind, LinkState, LossCause, RejectReason, Reply, Target,
};

fn answered(rig: &Rig) -> Vec<(i64, Event)> {
    rig.events_of(|e| matches!(e, Event::Answered { .. }))
}

// REQ: OA-IFC-018
#[test]
fn the_neighbour_answers_a_handoff_with_its_state_and_the_sector_it_routed_to() {
    let mut rig = Rig::up(SimConfig::normal());
    let t = rig.now;
    rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.run(1_000);
    let got = answered(&rig);
    assert_eq!(got.len(), 1);
    // 20 ms over the wire, 100 ms to answer, 20 ms back.
    assert_eq!(got[0].0, t + 140);
    let Event::Answered {
        kind,
        flight,
        reply,
        ..
    } = got[0].1
    else {
        panic!()
    };
    assert_eq!((kind, flight), (Kind::HandoffInitiate, dlh()));
    assert_eq!(
        reply,
        Reply::Ack {
            state: AckState::HandoffOffered,
            routed: Some(target("42")),
            differs: false
        }
    );
    assert_eq!(rig.us.counters.coordination_peer_state_differs, 0);
    assert_eq!(rig.sim.requests_seen, 1);
}

// REQ: OA-IFC-018
#[test]
fn a_handoff_with_no_sector_is_routed_to_the_sector_the_neighbour_chooses() {
    let mut rig = Rig::up(SimConfig::normal());
    rig.send(None, handoff(dlh(), "00")).unwrap();
    rig.run(1_000);
    let Event::Answered {
        reply: Reply::Ack {
            routed, differs, ..
        },
        ..
    } = answered(&rig)[0].1
    else {
        panic!()
    };
    assert_eq!(routed, Some(target("A1")));
    assert!(!differs, "00 leaves the choice to the receiver");
}

// REQ: OA-IFC-018
#[test]
fn a_silent_neighbour_leaves_the_exchange_to_fail_with_no_answer_while_the_link_stays_up() {
    let mut cfg = SimConfig::normal();
    cfg.mode = Mode::Silent;
    let mut rig = Rig::up(cfg);
    let t = rig.now;
    rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.run(18_001);
    let failed = rig.events_of(|e| matches!(e, Event::Failed { .. }));
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, t + 18_000, "three waits of six seconds");
    assert!(matches!(
        failed[0].1,
        Event::Failed {
            cause: FailCause::NoAnswer,
            ..
        }
    ));
    assert_eq!(rig.us.state(), LinkState::Up, "it still answers a probe");
    assert_eq!(
        rig.sim.requests_seen, 1,
        "the sends again are repeats, not new requests"
    );
    assert_eq!(rig.sim.link.counters.duplicates, 2);
    assert!(answered(&rig).is_empty());
}

// REQ: OA-IFC-018
#[test]
fn a_neighbour_that_states_another_state_or_another_sector_is_counted() {
    for mode in [Mode::Mismatch, Mode::Misroute] {
        let mut cfg = SimConfig::normal();
        cfg.mode = mode;
        let mut rig = Rig::up(cfg);
        rig.send(None, handoff(dlh(), "42")).unwrap();
        rig.run(1_000);
        let Event::Answered {
            reply: Reply::Ack { differs, .. },
            ..
        } = answered(&rig)[0].1
        else {
            panic!()
        };
        assert!(differs, "{mode:?}");
        assert_eq!(
            rig.us.counters.coordination_peer_state_differs, 1,
            "{mode:?}"
        );
        assert_eq!(rig.us.counters.exchanges_acknowledged, 1);
    }
}

// REQ: OA-IFC-018
#[test]
fn a_neighbour_that_refuses_gives_its_reason() {
    for reason in RejectReason::ALL {
        let mut cfg = SimConfig::normal();
        cfg.mode = Mode::Reject(reason);
        let mut rig = Rig::up(cfg);
        rig.send(None, point_out(dlh(), "42")).unwrap();
        rig.run(1_000);
        let Event::Answered { reply, .. } = answered(&rig)[0].1 else {
            panic!()
        };
        assert_eq!(reply, Reply::Reject(reason));
        assert_eq!(rig.us.counters.exchanges_rejected, 1);
        assert_eq!(rig.us.counters.coordination_peer_state_differs, 0);
    }
}

// REQ: OA-IFC-018
#[test]
fn an_answer_one_millisecond_before_the_wait_is_over_needs_no_resend_and_one_at_it_gets_one() {
    // 20 ms over the wire each way: an answer delay of 5,959 ms is an answer at 5,999 ms.
    for (delay, resent) in [(5_959, 0), (5_960, 1)] {
        let mut cfg = SimConfig::normal();
        cfg.answer_delay_ms = delay;
        let mut rig = Rig::up(cfg);
        let t = rig.now;
        rig.send(None, handoff(dlh(), "42")).unwrap();
        rig.run(7_000);
        assert_eq!(
            answered(&rig)[0].0,
            t + 5_999 + (delay - 5_959),
            "delay {delay}"
        );
        assert_eq!(rig.us.counters.retransmissions, resent, "delay {delay}");
        assert_eq!(rig.us.counters.exchanges_acknowledged, 1);
        assert!(rig
            .events_of(|e| matches!(e, Event::Failed { .. }))
            .is_empty());
    }
}

// REQ: OA-IFC-018
#[test]
fn the_neighbours_controller_accepts_a_handoff_and_approves_or_refuses_a_point_out_later() {
    let mut rig = Rig::up(SimConfig::normal());
    let hoi = rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.run(3_000);
    let requests = rig.events_of(|e| matches!(e, Event::Request(_)));
    // The accept, and after our answer to it the confirmation that it stands there too.
    assert_eq!(requests.len(), 2);
    let Event::Request(confirm) = requests[1].1 else {
        panic!()
    };
    assert_eq!(
        confirm.body,
        Body::HandoffConfirm {
            flight: dlh(),
            id: id()
        }
    );
    let Event::Request(m) = requests[0].1 else {
        panic!()
    };
    assert_eq!(
        m.header.reference,
        Some(hoi),
        "an accept names the handoff it accepts"
    );
    assert_eq!(
        m.body,
        Body::HandoffAccept {
            flight: dlh(),
            id: id(),
            by: target("A1")
        }
    );
    // 20 + 100 + 2,000 ms after the request reached it, plus the wire back.
    assert_eq!(requests[0].0, rig.sent[0].0 + 20 + 100 + 2_000 + 20);
    assert_eq!(
        rig.sim.link.counters.exchanges_acknowledged, 2,
        "our application's answers"
    );
    assert_eq!(rig.sim.link.counters.coordination_peer_state_differs, 0);

    for (decision, expect) in [
        (Decision::Accept, Kind::PointOutApprove),
        (Decision::Refuse, Kind::PointOutRefuse),
    ] {
        let mut cfg = SimConfig::normal();
        cfg.decision = decision;
        let mut rig = Rig::up(cfg);
        let prq = rig.send(None, point_out(dlh(), "42")).unwrap();
        rig.run(3_000);
        let Event::Request(m) = rig.events_of(|e| matches!(e, Event::Request(_)))[0].1 else {
            panic!()
        };
        assert_eq!((m.body.kind(), m.header.reference), (expect, Some(prq)));
    }

    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    let mut rig = Rig::up(cfg);
    rig.send(None, point_out(dlh(), "42")).unwrap();
    rig.run(30_000);
    assert!(rig.events_of(|e| matches!(e, Event::Request(_))).is_empty());
    assert_eq!(rig.us.state(), LinkState::Up);
}

// REQ: OA-IFC-018
#[test]
fn a_retraction_or_a_cancel_stops_what_the_neighbours_controller_was_about_to_do() {
    let mut rig = Rig::up(SimConfig::normal());
    let hoi = rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.run(500);
    rig.send(
        Some(hoi),
        Body::HandoffRetract {
            flight: dlh(),
            id: id(),
            from: target("42"),
        },
    )
    .unwrap();
    rig.run(10_000);
    assert!(
        rig.events_of(|e| matches!(e, Event::Request(_))).is_empty(),
        "no accept follows a retraction"
    );
    let acks: Vec<AckState> = answered(&rig)
        .iter()
        .filter_map(|(_, e)| match e {
            Event::Answered {
                reply: Reply::Ack { state, .. },
                ..
            } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(acks, [AckState::HandoffOffered, AckState::HandoffRetracted]);

    let mut rig = Rig::up(SimConfig::normal());
    let prq = rig.send(None, point_out(dlh(), "42")).unwrap();
    rig.run(500);
    rig.send(Some(prq), Body::PointOutCancel { flight: dlh() })
        .unwrap();
    rig.run(10_000);
    assert!(rig.events_of(|e| matches!(e, Event::Request(_))).is_empty());
    assert_eq!(rig.us.counters.coordination_peer_state_differs, 0);
}

// REQ: OA-IFC-019
#[test]
fn a_cut_wire_drops_what_is_on_it_and_each_end_finds_the_other_lost() {
    let mut rig = Rig::up(SimConfig::normal());
    rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.run(10);
    rig.sim.set_cut(true);
    let cut_at = rig.now;
    let last = rig.last_rx;
    rig.run(16_000);
    assert!(
        answered(&rig).is_empty(),
        "the answer was on the wire when it was cut"
    );
    let lost = rig.events_of(|e| matches!(e, Event::LinkLost(_)));
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0], (last + 15_000, Event::LinkLost(LossCause::Silent)));
    let failed = rig.events_of(|e| matches!(e, Event::Failed { .. }));
    assert_eq!(failed.len(), 1);
    assert_eq!(
        failed[0].0,
        last + 15_000,
        "failed in the call that found the link lost"
    );
    assert!(matches!(
        failed[0].1,
        Event::Failed {
            cause: FailCause::LinkLost,
            ..
        }
    ));
    assert!(rig.now - cut_at < 60_000);
    assert_ne!(
        rig.sim.link.state(),
        LinkState::Up,
        "the neighbour finds ours lost as well"
    );
    assert_eq!(rig.us.state(), LinkState::Lost);
}

// REQ: OA-IFC-019
#[test]
fn a_restored_wire_brings_the_link_up_again_from_the_next_request_to_open() {
    let mut rig = Rig::up(SimConfig::normal());
    rig.sim.set_cut(true);
    rig.run(20_000);
    assert_eq!(rig.us.state(), LinkState::Lost);
    rig.sim.set_cut(false);
    rig.run(12_000);
    assert_eq!(rig.us.state(), LinkState::Up);
    assert!(rig.sim.is_up());
    assert_eq!(rig.us.counters.opened, 2);
    assert_eq!(rig.us.counters.lost, 1);
    // And it carries traffic again.
    rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.run(1_000);
    assert_eq!(answered(&rig).len(), 1);
    assert!(!rig.sim.is_cut());
}

// REQ: OA-IFC-020
#[test]
fn a_plan_transfer_a_handoff_and_a_point_out_are_exchanged_with_the_neighbour_end_to_end() {
    let mut rig = Rig::up(SimConfig::normal());
    let plan = Body::Plan {
        flight: dlh(),
        aircraft: *b"B738",
        boundary_fix: *b"BUNTS",
        estimate_min: 23 * 60 + 45,
        level_100ft: 350,
        route: oa_ifc::Route::new(b"KMSP.DCT.BUNTS").unwrap(),
    };
    rig.send(None, plan).unwrap();
    rig.run(500);
    let hoi = rig.send(None, handoff(dlh(), "42")).unwrap();
    rig.send(None, point_out(flight("BAW1", 0o1200), "17"))
        .unwrap();
    rig.run(3_000);
    let states: Vec<(Kind, AckState)> = answered(&rig)
        .iter()
        .filter_map(|(_, e)| match e {
            Event::Answered {
                kind,
                reply: Reply::Ack { state, .. },
                ..
            } => Some((*kind, *state)),
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        [
            (Kind::Plan, AckState::PlanHeld),
            (Kind::HandoffInitiate, AckState::HandoffOffered),
            (Kind::PointOutRequest, AckState::PointOutOpen),
        ]
    );
    let requests: Vec<Body> = rig
        .events_of(|e| matches!(e, Event::Request(_)))
        .iter()
        .filter_map(|(_, e)| {
            if let Event::Request(m) = e {
                Some(m.body)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(requests.len(), 3);
    assert!(requests.contains(&Body::HandoffAccept {
        flight: dlh(),
        id: id(),
        by: target("A1")
    }));
    assert!(requests.contains(&Body::PointOutApprove {
        flight: flight("BAW1", 0o1200),
        by: target("A1")
    }));
    assert!(rig
        .sent
        .iter()
        .any(|(_, m)| m.header.reference == Some(hoi) || m.body.kind() == Kind::Ack));
    assert_eq!(rig.us.counters.coordination_peer_state_differs, 0);
    assert_eq!(rig.sim.link.counters.coordination_peer_state_differs, 0);
}

// REQ: OA-IFC-020
#[test]
fn the_neighbour_can_offer_us_a_handoff_which_we_answer_and_accept() {
    let mut rig = Rig::up(SimConfig::normal());
    rig.answer_requests = false;
    assert!(rig.sim.offer_handoff(
        rig.now,
        dlh(),
        place(),
        Target {
            unit: US,
            sector: *b"07"
        }
    ));
    rig.run(500);
    let requests = rig.events_of(|e| matches!(e, Event::Request(_)));
    assert_eq!(requests.len(), 1);
    let Event::Request(m) = requests[0].1 else {
        panic!()
    };
    let Body::HandoffInitiate { id: theirs, .. } = m.body else {
        panic!()
    };
    // Our application answers, then accepts on the number of the handoff.
    let mut out = oa_ifc::Outbox::new();
    rig.us
        .answer(
            m.header.number,
            oa_ifc::Answer::Ack {
                state: AckState::HandoffOffered,
                routed: Some(Target {
                    unit: US,
                    sector: *b"07",
                }),
            },
            &mut out,
        )
        .unwrap();
    for msg in out.messages() {
        rig.sim.deliver(rig.now, &bytes(msg));
    }
    rig.run(500);
    rig.send(
        Some(m.header.number),
        Body::HandoffAccept {
            flight: dlh(),
            id: theirs,
            by: Target {
                unit: US,
                sector: *b"07",
            },
        },
    )
    .unwrap();
    rig.run(500);
    assert_eq!(rig.sim.link.counters.exchanges_acknowledged, 1);
    assert_eq!(rig.us.counters.exchanges_acknowledged, 1);
    assert!(rig.sim.requests_seen >= 1);
    assert_eq!(
        rig.sim.last_request.map(|m| m.body.kind()),
        Some(Kind::HandoffAccept)
    );
}

// REQ: OA-IFC-021
#[test]
fn the_controller_reads_what_did_not_complete_and_is_sent_to_voice() {
    let f = dlh();
    let peer = THEM;
    let say =
        |kind, outcome| exchange_notice(kind, &f, &peer, outcome).map(|n| n.as_str().to_owned());
    assert_eq!(
        say(Kind::HandoffInitiate, Outcome::Failed(FailCause::LinkLost)).unwrap(),
        "HANDOFF DLH499 TO KZDC NOT COMPLETED, LINK LOST - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(Kind::PointOutRequest, Outcome::Failed(FailCause::NoAnswer)).unwrap(),
        "POINT OUT DLH499 TO KZDC NOT COMPLETED, NO ANSWER - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(
            Kind::Plan,
            Outcome::Answered(Reply::Reject(RejectReason::UnknownSector))
        )
        .unwrap(),
        "PLAN DLH499 TO KZDC REFUSED: SECTOR NOT HELD - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(
            Kind::HandoffRetract,
            Outcome::Answered(Reply::Ack {
                state: AckState::PlanHeld,
                routed: None,
                differs: true
            })
        )
        .unwrap(),
        "HANDOFF DLH499 TO KZDC: NEIGHBOUR HOLDS A DIFFERENT PICTURE - COORDINATE BY VOICE"
    );
    // An exchange that completed as sent, and one the caller closed, say nothing.
    assert_eq!(
        say(
            Kind::HandoffInitiate,
            Outcome::Answered(Reply::Ack {
                state: AckState::HandoffOffered,
                routed: None,
                differs: false
            })
        ),
        None
    );
    assert_eq!(
        say(Kind::HandoffInitiate, Outcome::Failed(FailCause::Closed)),
        None
    );
}

// REQ: OA-IFC-021
#[test]
fn every_reason_has_its_own_words_and_no_notice_is_longer_than_the_room_for_it() {
    let mut words: Vec<&str> = RejectReason::ALL
        .iter()
        .map(|r| oa_ifc::notice::reason_text(*r))
        .collect();
    words.sort_unstable();
    words.dedup();
    assert_eq!(words.len(), 8);
    let mut f = dlh();
    f.acid = *b"ABCDEFG";
    for kind in [Kind::Plan, Kind::HandoffInitiate, Kind::PointOutRequest] {
        for reason in RejectReason::ALL {
            let n = exchange_notice(kind, &f, b"ZZZZ", Outcome::Answered(Reply::Reject(reason)))
                .unwrap();
            assert!(
                n.as_str().len() < oa_ifc::notice::NOTICE_MAX,
                "{}",
                n.as_str()
            );
            assert!(n.as_str().ends_with("COORDINATE BY VOICE"));
        }
    }
}
