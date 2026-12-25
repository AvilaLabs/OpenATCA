//! The wake cues' state as bytes (OA-REG-153): the pairs with a cue and the pairs past the gate on
//! the last scan, the alerts in force, the run's alert log and what it had no room for.

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

impl WakeSession {
    /// Appends what one scan leaves for the next.
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let WakeSession {
            // The config's, to `finals`.
            sha256: _,
            table_sha256: _,
            margin_m: _,
            names: _,
            finals: _,
            frame,
            held,
            paired,
            open,
            // Scratch, emptied before use.
            scratch: _,
            log,
            types: _,
        } = self;
        // The rest of the frame is made anew by each scan.
        enc.u32(frame.log_lost);
        enc.usize(held.len());
        for pair in held {
            let HeldPair {
                final_index,
                follower,
                leader,
                state,
                basis,
            } = pair;
            pair_encode((*final_index, *follower, *leader), enc);
            enc.u8(*state as u8);
            enc.u8(*basis as u8);
        }
        let Paired { last, now: _ } = paired;
        enc.usize(last.len());
        for pair in last {
            let PairKey {
                final_index,
                follower,
                leader,
            } = pair;
            pair_encode((*final_index, *follower, *leader), enc);
        }
        enc.usize(open.len());
        for alert in open {
            let OpenAlert {
                final_index,
                follower,
                leader,
                gap_m,
                required_m,
                basis,
            } = alert;
            pair_encode((*final_index, *follower, *leader), enc);
            enc.f64(*gap_m);
            enc.f64(*required_m);
            enc.u8(*basis as u8);
        }
        enc.usize(log.len());
        for entry in log {
            let WakeLogEntry {
                time_ns,
                final_index,
                follower,
                leader,
                event,
                gap_m,
                required_m,
                basis,
            } = entry;
            enc.i64(*time_ns);
            pair_encode((*final_index, *follower, *leader), enc);
            enc.u8(match event {
                WakeEvent::Start => 0,
                WakeEvent::End(EndReason::Cleared) => 1,
                WakeEvent::End(EndReason::NoCue) => 2,
            });
            enc.f64(*gap_m);
            enc.f64(*required_m);
            enc.u8(*basis as u8);
        }
    }

    /// Reads what [`WakeSession::encode`] wrote into a session made with the same config.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.frame.log_lost = dec.u32()?;
        self.held.clear();
        for _ in 0..dec.len(MAX_CUES, "wake.held")? {
            self.held.push(HeldPair {
                final_index: dec.u8()?,
                follower: dec.u32()?,
                leader: dec.u32()?,
                state: match dec.u8()? {
                    0 => CueState::Normal,
                    1 => CueState::Caution,
                    2 => CueState::Alert,
                    tag => return Err(CodecError::UnknownTag("wake.state", tag)),
                },
                basis: basis_decode(dec)?,
            });
        }
        self.paired.last.clear();
        for _ in 0..dec.len(MAX_PAIRS, "wake.paired")? {
            self.paired.last.push(PairKey {
                final_index: dec.u8()?,
                follower: dec.u32()?,
                leader: dec.u32()?,
            });
        }
        self.open.clear();
        for _ in 0..dec.len(MAX_CUES, "wake.open")? {
            self.open.push(OpenAlert {
                final_index: dec.u8()?,
                follower: dec.u32()?,
                leader: dec.u32()?,
                gap_m: dec.f64()?,
                required_m: dec.f64()?,
                basis: basis_decode(dec)?,
            });
        }
        self.log.clear();
        for _ in 0..dec.len(MAX_LOG, "wake.log")? {
            self.log.push(WakeLogEntry {
                time_ns: dec.i64()?,
                final_index: dec.u8()?,
                follower: dec.u32()?,
                leader: dec.u32()?,
                event: match dec.u8()? {
                    0 => WakeEvent::Start,
                    1 => WakeEvent::End(EndReason::Cleared),
                    2 => WakeEvent::End(EndReason::NoCue),
                    tag => return Err(CodecError::UnknownTag("wake.event", tag)),
                },
                gap_m: dec.f64()?,
                required_m: dec.f64()?,
                basis: basis_decode(dec)?,
            });
        }
        Ok(())
    }
}

fn pair_encode((final_index, follower, leader): (u8, u32, u32), enc: &mut Enc) {
    enc.u8(final_index);
    enc.u32(follower);
    enc.u32(leader);
}

fn basis_decode(dec: &mut Dec<'_>) -> Result<Basis, CodecError> {
    match dec.u8()? {
        0 => Ok(Basis::Now),
        1 => Ok(Basis::Predicted),
        tag => Err(CodecError::UnknownTag("wake.basis", tag)),
    }
}

#[cfg(test)]
#[path = "bytes_tests.rs"]
mod tests;
