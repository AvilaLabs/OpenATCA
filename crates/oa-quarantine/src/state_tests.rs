//! The quarantine queue as bytes (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

extern crate alloc;

use super::*;
use crate::{queue_front, queue_new, route_input, InputOutcome, REASON_WORK_BUDGET};
use alloc::vec::Vec;

fn refused(source: InputSource, item_id: u64) -> InputOutcome {
    InputOutcome {
        identity: InputIdentity {
            source,
            source_instance: 1,
            item_id,
        },
        refusal_reasons: ReasonFlags(REASON_WORK_BUDGET),
        clock_domain_id: 1,
        started_at_ns: 1,
        completed_at_ns: 2,
        elapsed_limit_ns: 1,
        work_units: 0,
        work_limit: 1,
    }
}

fn original() -> QuarantineQueue {
    let mut queue = queue_new();
    for item in [1, 2] {
        route_input(&mut queue, refused(InputSource::FlightData, item)).unwrap();
    }
    route_input(&mut queue, refused(InputSource::Adaptation, 3)).unwrap();
    queue
}

fn written(queue: &QuarantineQueue) -> Vec<u8> {
    let mut enc = Enc::new();
    queue_state_encode(queue, &mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<QuarantineQueue, CodecError> {
    let mut queue = queue_new();
    let mut dec = Dec::new(bytes);
    queue_state_decode(&mut queue, &mut dec)?;
    dec.finish()?;
    Ok(queue)
}

// REQ: OA-REG-152
#[test]
fn the_queue_read_back_is_the_one_written() {
    let queue = original();
    let back = read(&written(&queue)).unwrap();
    assert_eq!(back, queue);
    let front = queue_front(&back, InputSource::FlightData).unwrap();
    assert_eq!(front.unwrap().identity.item_id, 1);
}

// REQ: OA-REG-152
#[test]
fn a_queue_that_does_not_fit_is_refused_by_field() {
    let refused = |change: fn(&mut QuarantineQueue)| {
        let mut queue = original();
        change(&mut queue);
        read(&written(&queue)).unwrap_err()
    };
    let field = CodecError::BadValue;
    assert_eq!(refused(|q| q.heads[0] = 128), field("quarantine.ring"));
    assert_eq!(refused(|q| q.lengths[1] = 129), field("quarantine.ring"));
    assert_eq!(
        refused(|q| q.events[0].identity.item_id = 0),
        field("quarantine.event")
    );
    assert_eq!(
        refused(|q| q.events[1].reasons = ReasonFlags(0)),
        field("quarantine.event")
    );
}
