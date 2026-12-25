//! The queue as bytes (OA-REG-152): each source's counts and its pending events, oldest first
//! from the place its ring starts. The checkpoint of the release chain is not in them: it is the
//! chain's, and the reader's queue keeps the one it was made with. Every type is taken apart with
//! no `..`.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{
    empty_event, InputIdentity, InputSource, QuarantineEvent, QuarantineQueue, ReasonFlags,
    SourceStats, DEFINED_REASON_MASK, INPUT_SOURCE_COUNT, MAX_PENDING_EVENTS,
    MAX_PENDING_PER_SOURCE,
};

const SOURCES: [InputSource; INPUT_SOURCE_COUNT] = [
    InputSource::FlightData,
    InputSource::Surveillance,
    InputSource::Adaptation,
];

/// The slot of the event `n` places after `head` in the segment of source `at`.
fn slot(at: usize, head: u16, n: usize) -> usize {
    at * MAX_PENDING_PER_SOURCE + (usize::from(head) + n) % MAX_PENDING_PER_SOURCE
}

fn event_encode(event: &QuarantineEvent, enc: &mut Enc) {
    let QuarantineEvent {
        identity,
        reasons,
        clock_domain_id,
        completed_at_ns,
    } = event;
    // The source is the segment's.
    let InputIdentity {
        source: _,
        source_instance,
        item_id,
    } = identity;
    enc.u16(*source_instance);
    enc.u64(*item_id);
    enc.u16(reasons.0);
    enc.u32(*clock_domain_id);
    enc.i64(*completed_at_ns);
}

fn event_decode(source: InputSource, dec: &mut Dec<'_>) -> Result<QuarantineEvent, CodecError> {
    let identity = InputIdentity {
        source,
        source_instance: dec.u16()?,
        item_id: dec.u64()?,
    };
    let reasons = dec.u16()?;
    let event = QuarantineEvent {
        identity,
        reasons: ReasonFlags(reasons),
        clock_domain_id: dec.u32()?,
        completed_at_ns: dec.i64()?,
    };
    let stated =
        identity.source_instance != 0 && identity.item_id != 0 && event.clock_domain_id != 0;
    let known = reasons != 0 && reasons & !DEFINED_REASON_MASK == 0;
    refuse_unless(stated && known, "quarantine.event")?;
    Ok(event)
}

/// Appends the queue.
pub fn queue_state_encode(queue: &QuarantineQueue, enc: &mut Enc) {
    let QuarantineQueue {
        events,
        heads,
        lengths,
        stats,
        release_audit_checkpoint: _,
    } = queue;
    for (at, ((head, length), stats)) in heads.iter().zip(lengths).zip(stats).enumerate() {
        let SourceStats {
            accepted,
            queued,
            queue_full_manual_events,
            acknowledged,
            reason_counts,
        } = stats;
        for count in [accepted, queued, queue_full_manual_events, acknowledged] {
            enc.u64(*count);
        }
        for count in reason_counts {
            enc.u64(*count);
        }
        enc.u16(*head);
        enc.u16(*length);
        for n in 0..usize::from(*length) {
            if let Some(event) = events.get(slot(at, *head, n)) {
                event_encode(event, enc);
            }
        }
    }
}

/// Reads into `queue` what [`queue_state_encode`] wrote. After a refusal the queue is not to be
/// used.
pub fn queue_state_decode(
    queue: &mut QuarantineQueue,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    queue.events = [empty_event(); MAX_PENDING_EVENTS];
    let rings = queue.heads.iter_mut().zip(&mut queue.lengths);
    let sources = SOURCES.iter().zip(rings.zip(&mut queue.stats));
    for (at, (source, ((head, length), stats))) in sources.enumerate() {
        for count in [
            &mut stats.accepted,
            &mut stats.queued,
            &mut stats.queue_full_manual_events,
            &mut stats.acknowledged,
        ] {
            *count = dec.u64()?;
        }
        for count in &mut stats.reason_counts {
            *count = dec.u64()?;
        }
        *head = dec.u16()?;
        *length = dec.u16()?;
        let fits = usize::from(*head) < MAX_PENDING_PER_SOURCE
            && usize::from(*length) <= MAX_PENDING_PER_SOURCE;
        refuse_unless(fits, "quarantine.ring")?;
        for n in 0..usize::from(*length) {
            let event = event_decode(*source, dec)?;
            if let Some(into) = queue.events.get_mut(slot(at, *head, n)) {
                *into = event;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
