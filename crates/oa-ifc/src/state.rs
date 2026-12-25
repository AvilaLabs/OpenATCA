//! A link as bytes, for a session's saved state (OA-REG-155): everything it holds, with each
//! message it keeps in its wire form. An engine that begins from a state goes on following the log,
//! and the next frame there is judged by these numbers, waiting exchanges and answers.

use crate::link::{Inbound, Link, LinkConfig, LinkCounters, LinkState, Pending, Probe};
use crate::message::{Kind, Message, NUMBER_MODULUS};
use crate::wire::{decode, encode, WIRE_MAX};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

/// The counters of a link, in the order they are written.
const COUNTERS: usize = 23;

impl Link {
    /// Appends what the link holds. `Err` names what has no wire form.
    pub fn state_encode(&self, enc: &mut Enc) -> Result<(), &'static str> {
        // Taken apart with no `..`, here and below, so that a new field is judged.
        let Link {
            cfg,
            state,
            next_number,
            last_heard_ms,
            last_proof_ms,
            heard,
            losses,
            peer_generation,
            peer_up,
            old_starts,
            open_sent_ms,
            open_tries,
            open_number,
            probe,
            pending,
            inbound,
            arrivals,
            counters,
        } = self;
        cfg_encode(cfg, enc);
        enc.u8(match state {
            LinkState::Inactive => 0,
            LinkState::Opening => 1,
            LinkState::Up => 2,
            LinkState::Lost => 3,
        });
        enc.u16(*next_number);
        enc.i64(*last_heard_ms);
        enc.i64(*last_proof_ms);
        enc.bool(heard.is_some());
        enc.u16(heard.unwrap_or(0));
        enc.u32(*losses);
        for generation in [peer_generation, peer_up] {
            enc.bool(generation.is_some());
            enc.u64(generation.unwrap_or(0));
        }
        old_starts.iter().for_each(|&start| enc.u32(start));
        enc.i64(*open_sent_ms);
        enc.u8(*open_tries);
        enc.u16(*open_number);
        enc.bool(probe.is_some());
        if let Some(Probe {
            first,
            sent_ms,
            misses,
        }) = probe
        {
            enc.u16(*first);
            enc.i64(*sent_ms);
            enc.u8(*misses);
        }
        // Each in its place: the places are gone through in order.
        for slot in pending {
            enc.bool(slot.is_some());
            if let Some(Pending {
                message,
                deadline_ms,
                tries,
            }) = slot
            {
                message_encode(message, enc)?;
                enc.i64(*deadline_ms);
                enc.u8(*tries);
            }
        }
        for slot in inbound {
            enc.bool(slot.is_some());
            if let Some(Inbound {
                request,
                answer,
                seq,
            }) = slot
            {
                message_encode(request, enc)?;
                enc.bool(answer.is_some());
                if let Some(answer) = answer {
                    message_encode(answer, enc)?;
                }
                enc.u64(*seq);
            }
        }
        enc.u64(*arrivals);
        counters_encode(counters, enc);
        Ok(())
    }

    /// Reads into a link between the same two facilities, with the same times, what
    /// [`Link::state_encode`] wrote: the number of the start is the writer's. A refusal leaves the
    /// link not to be used.
    pub fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.cfg = cfg_decode(dec, &self.cfg)?;
        self.state = match dec.u8()? {
            0 => LinkState::Inactive,
            1 => LinkState::Opening,
            2 => LinkState::Up,
            3 => LinkState::Lost,
            tag => return Err(CodecError::UnknownTag("link.state", tag)),
        };
        self.next_number = number_decode(dec)?;
        self.last_heard_ms = dec.i64()?;
        self.last_proof_ms = dec.i64()?;
        let (some, heard) = (dec.bool()?, number_decode(dec)?);
        self.heard = some.then_some(heard);
        self.losses = dec.u32()?;
        for generation in [&mut self.peer_generation, &mut self.peer_up] {
            let (some, value) = (dec.bool()?, dec.u64()?);
            *generation = some.then_some(value);
        }
        self.old_starts = dec.u32s()?;
        self.open_sent_ms = dec.i64()?;
        self.open_tries = dec.u8()?;
        self.open_number = number_decode(dec)?;
        self.probe = if dec.bool()? {
            Some(Probe {
                first: number_decode(dec)?,
                sent_ms: dec.i64()?,
                misses: dec.u8()?,
            })
        } else {
            None
        };
        for slot in &mut self.pending {
            *slot = if dec.bool()? {
                Some(Pending {
                    message: message_decode(dec, Kind::is_exchange)?,
                    deadline_ms: dec.i64()?,
                    tries: dec.u8()?,
                })
            } else {
                None
            };
        }
        for slot in &mut self.inbound {
            *slot = if dec.bool()? {
                let request = message_decode(dec, Kind::is_exchange)?;
                let answer = if dec.bool()? {
                    let answers = |kind| matches!(kind, Kind::Ack | Kind::Reject);
                    Some(message_decode(dec, answers)?)
                } else {
                    None
                };
                Some(Inbound {
                    request,
                    answer,
                    seq: dec.u64()?,
                })
            } else {
                None
            };
        }
        self.arrivals = dec.u64()?;
        self.counters = counters_decode(dec)?;
        Ok(())
    }
}

fn cfg_encode(cfg: &LinkConfig, enc: &mut Enc) {
    let LinkConfig {
        local,
        peer,
        session,
        transfer_reply_ms,
        plan_reply_ms,
        point_out_reply_ms,
        retries,
        alive_idle_ms,
        alive_reply_ms,
        alive_misses,
        open_retry_ms,
        open_tries,
        reopen_ms,
    } = cfg;
    enc.raw(local);
    enc.raw(peer);
    enc.u32(*session);
    enc.i64(*transfer_reply_ms);
    enc.i64(*plan_reply_ms);
    enc.i64(*point_out_reply_ms);
    enc.u8(*retries);
    enc.i64(*alive_idle_ms);
    enc.i64(*alive_reply_ms);
    enc.u8(*alive_misses);
    enc.i64(*open_retry_ms);
    enc.u8(*open_tries);
    enc.i64(*reopen_ms);
}

fn cfg_decode(dec: &mut Dec<'_>, own: &LinkConfig) -> Result<LinkConfig, CodecError> {
    let read = LinkConfig {
        local: dec.arr()?,
        peer: dec.arr()?,
        session: dec.u32()?,
        transfer_reply_ms: dec.i64()?,
        plan_reply_ms: dec.i64()?,
        point_out_reply_ms: dec.i64()?,
        retries: dec.u8()?,
        alive_idle_ms: dec.i64()?,
        alive_reply_ms: dec.i64()?,
        alive_misses: dec.u8()?,
        open_retry_ms: dec.i64()?,
        open_tries: dec.u8()?,
        reopen_ms: dec.i64()?,
    };
    refuse_unless(
        read.local == own.local && read.peer == own.peer,
        "link.ends",
    )?;
    refuse_unless(own.with_session(read.session) == read, "link.times")?;
    Ok(read)
}

fn number_decode(dec: &mut Dec<'_>) -> Result<u16, CodecError> {
    let number = dec.u16()?;
    refuse_unless(number < NUMBER_MODULUS, "link.number").map(|()| number)
}

/// A message as its length and its wire form.
fn message_encode(message: &Message, enc: &mut Enc) -> Result<(), &'static str> {
    let mut wire = [0; WIRE_MAX];
    let len = encode(message, &mut wire).map_err(|_| "link.message")?;
    enc.u8(u8::try_from(len).map_err(|_| "link.message")?);
    enc.raw(wire.get(..len).ok_or("link.message")?);
    Ok(())
}

/// A message of a kind that `held` allows in the place it is read for.
fn message_decode(dec: &mut Dec<'_>, held: fn(Kind) -> bool) -> Result<Message, CodecError> {
    let len = usize::from(dec.u8()?);
    let message = decode(dec.rest(len)?).map_err(|_| CodecError::BadValue("link.message"))?;
    refuse_unless(held(message.body.kind()), "link.message").map(|()| message)
}

fn counters_encode(counters: &LinkCounters, enc: &mut Enc) {
    let LinkCounters {
        opened,
        lost,
        exchanges_sent,
        retransmissions,
        exchanges_acknowledged,
        exchanges_rejected,
        exchanges_failed_no_answer,
        exchanges_failed_link_lost,
        coordination_peer_state_differs,
        requests_received,
        requests_answered,
        duplicates,
        bad_frames,
        misaddressed,
        ignored_not_up,
        unmatched_replies,
        rejects_sent,
        pending_full,
        inbound_full,
        peer_restarts,
        earlier_connection,
        statements_sent,
        statements_received,
    } = *counters;
    let all: [u64; COUNTERS] = [
        opened,
        lost,
        exchanges_sent,
        retransmissions,
        exchanges_acknowledged,
        exchanges_rejected,
        exchanges_failed_no_answer,
        exchanges_failed_link_lost,
        coordination_peer_state_differs,
        requests_received,
        requests_answered,
        duplicates,
        bad_frames,
        misaddressed,
        ignored_not_up,
        unmatched_replies,
        rejects_sent,
        pending_full,
        inbound_full,
        peer_restarts,
        earlier_connection,
        statements_sent,
        statements_received,
    ];
    all.iter().for_each(|&count| enc.u64(count));
}

fn counters_decode(dec: &mut Dec<'_>) -> Result<LinkCounters, CodecError> {
    Ok(LinkCounters {
        opened: dec.u64()?,
        lost: dec.u64()?,
        exchanges_sent: dec.u64()?,
        retransmissions: dec.u64()?,
        exchanges_acknowledged: dec.u64()?,
        exchanges_rejected: dec.u64()?,
        exchanges_failed_no_answer: dec.u64()?,
        exchanges_failed_link_lost: dec.u64()?,
        coordination_peer_state_differs: dec.u64()?,
        requests_received: dec.u64()?,
        requests_answered: dec.u64()?,
        duplicates: dec.u64()?,
        bad_frames: dec.u64()?,
        misaddressed: dec.u64()?,
        ignored_not_up: dec.u64()?,
        unmatched_replies: dec.u64()?,
        rejects_sent: dec.u64()?,
        pending_full: dec.u64()?,
        inbound_full: dec.u64()?,
        peer_restarts: dec.u64()?,
        earlier_connection: dec.u64()?,
        statements_sent: dec.u64()?,
        statements_received: dec.u64()?,
    })
}
