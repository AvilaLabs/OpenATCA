//! The final monitor's state as bytes (OA-REG-153): for each pair the core's clocks, the alerts of
//! the last due evaluation, which a frame that is not due shows again, and a standing loss. The
//! pairs and their geometry are the adaptation's and come from the caller.

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

const LOSSES: [FinalMonitorDegradation; 8] = [
    FinalMonitorDegradation::SurveillanceUnavailable,
    FinalMonitorDegradation::OverCapacity,
    FinalMonitorDegradation::UnusableUncertainty,
    FinalMonitorDegradation::StalePrediction,
    FinalMonitorDegradation::InputCadence,
    FinalMonitorDegradation::StalePredictionAndInputCadence,
    FinalMonitorDegradation::InvalidPrediction,
    FinalMonitorDegradation::CoreRefusal,
];

impl FinalMonitorSession {
    /// Appends what one frame leaves for the next.
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let FinalMonitorSession {
            pairs,
            marker_budget: _,
            adaptation_sha256: _,
        } = self;
        enc.usize(pairs.len());
        for held in pairs {
            let ConfiguredPair {
                spec: _,
                pair: _,
                plane: _,
                state,
                latest,
                loss,
            } = held;
            let core::FinalMonitorState {
                last_input_frame_ns,
                last_evaluation_ns,
                clock_flags,
                reserved: _,
            } = state;
            enc.u64(*last_input_frame_ns);
            enc.u64(*last_evaluation_ns);
            enc.u8(*clock_flags);
            enc.usize(latest.len());
            for alert in latest {
                alert_encode(alert, enc);
            }
            // 0 for none, else the reason's place in `LOSSES` and one.
            enc.u8(loss.map_or(0, |loss| loss as u8 + 1));
        }
    }

    /// Reads what [`FinalMonitorSession::encode`] wrote into a session made from the same
    /// adaptation.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        refuse_unless(dec.usize()? == self.pairs.len(), "final_monitor.pairs")?;
        for held in &mut self.pairs {
            held.state.last_input_frame_ns = dec.u64()?;
            held.state.last_evaluation_ns = dec.u64()?;
            held.state.clock_flags = dec.u8()?;
            held.latest.clear();
            for _ in 0..dec.len(core::MAX_TRACKS, "final_monitor.latest")? {
                held.latest.push(alert_decode(dec)?);
            }
            held.loss = match dec.u8()? {
                0 => None,
                tag => Some(
                    *LOSSES
                        .get(usize::from(tag) - 1)
                        .ok_or(CodecError::UnknownTag("final_monitor.loss", tag))?,
                ),
            };
        }
        Ok(())
    }
}

fn alert_encode(alert: &RegionalFinalMonitorAlert, enc: &mut Enc) {
    let RegionalFinalMonitorAlert {
        address,
        pair_id,
        severity,
        lat_e7,
        lon_e7,
        seconds_to_entry_milli,
    } = alert;
    let core::FinalPairId {
        first_runway_id,
        first_end_name,
        second_runway_id,
        second_end_name,
    } = pair_id;
    enc.u32(*address);
    enc.u32(*first_runway_id);
    enc.raw(first_end_name);
    enc.u32(*second_runway_id);
    enc.raw(second_end_name);
    enc.u8(*severity as u8);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.u32(*seconds_to_entry_milli);
}

fn alert_decode(dec: &mut Dec<'_>) -> Result<RegionalFinalMonitorAlert, CodecError> {
    Ok(RegionalFinalMonitorAlert {
        address: dec.u32()?,
        pair_id: core::FinalPairId {
            first_runway_id: dec.u32()?,
            first_end_name: dec.arr()?,
            second_runway_id: dec.u32()?,
            second_end_name: dec.arr()?,
        },
        severity: match dec.u8()? {
            0 => core::FinalSeverity::Caution,
            1 => core::FinalSeverity::Warning,
            tag => return Err(CodecError::UnknownTag("final_monitor.severity", tag)),
        },
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        seconds_to_entry_milli: dec.u32()?,
    })
}

#[cfg(test)]
#[path = "bytes_tests.rs"]
mod tests;
