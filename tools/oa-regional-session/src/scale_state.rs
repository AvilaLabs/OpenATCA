//! What a session's state costs at the synthetic load (OA-REG-156): its size, the time to write,
//! hash and read it, and the resident memory the writing takes. Printed, never hashed, and no
//! limit is enforced. Shell (B1, B3, B7).

use crate::input_log::{apply_input, encode_input, Evidence, InputSide, LogInput};
use crate::runtime::state::session::{decode, encode, encode_into, Beside, Position};
use crate::scale_load::ScaleLoad;
use crate::scale_memory::Stage;
use crate::scale_recovery::second_stamp;
use crate::scale_run::{centre_for, new_runtime, profile_for, RunConfig};
use std::time::Instant;

/// The measurement at one cutoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateCost {
    pub aircraft: usize,
    pub cutoffs: u32,
    pub bytes: u64,
    /// Nanoseconds to write the state into the room a first one left, without its digest: what the
    /// session's step pays, behind the frame.
    pub encode_ns: u64,
    /// Nanoseconds to apply the last cutoff.
    pub step_ns: u64,
    /// The bytes of the last cutoff's record in the log.
    pub record_bytes: u64,
    /// Nanoseconds to hash that many bytes, alone.
    pub hash_ns: u64,
    pub decode_ns: u64,
    /// Resident memory before the state is written, and its peak until the state is held.
    pub resident_before_kib: u64,
    pub resident_peak_kib: u64,
    /// Whether the peak was set back before the writing: if not, it is the whole run's.
    pub peak_reset: bool,
    /// The state read into a new runtime wrote the same bytes.
    pub same: bool,
}

fn elapsed_ns(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Runs the load for `cutoffs` cutoffs, then writes its state and reads it into a new runtime.
pub fn state_at(config: &RunConfig, cutoffs: u32) -> Result<StateCost, String> {
    let fresh = || {
        new_runtime(
            centre_for(config.load.variant),
            profile_for(config.render),
            false,
        )
    };
    let load = ScaleLoad::new(config.load);
    let mut runtime = fresh()?;
    // Kept as a session keeps it, from every input it applies.
    let mut beside = Beside::default();
    let (mut step_ns, mut record_bytes) = (0, 0);
    for second in 1..=cutoffs {
        let input = LogInput::Step {
            batch: load.batch(second)?,
            stamp: second_stamp(second),
        };
        let before = Instant::now();
        let evidence = apply_input(&mut runtime, &input).evidence;
        step_ns = elapsed_ns(before);
        if second == cutoffs {
            let (_, body) = encode_input(&input).map_err(|e| e.text())?;
            record_bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
        }
        if let Evidence::Refused(why) = &evidence {
            return Err(format!("cutoff {second}: {why}"));
        }
        beside.setup.note(&input, &evidence);
    }
    // Writing 5 sets the process's peak resident size back to what it holds now.
    let peak_reset = std::fs::write("/proc/self/clear_refs", "5").is_ok();
    let resident_before_kib = Stage::now("before").vm_rss_kib;
    let first = encode_into(&runtime, &beside, Position::default(), Vec::new())?;
    let before = Instant::now();
    let room = encode_into(&runtime, &beside, Position::default(), first)?;
    let encode_ns = elapsed_ns(before);
    drop(room);
    let state = encode(&runtime, &beside, Position::default())?;
    let resident_peak_kib = Stage::now("held").vm_hwm_kib;
    let before = Instant::now();
    let digest = oa_sha256::sha256(&state);
    let hash_ns = elapsed_ns(before);
    std::hint::black_box(digest);
    let mut into = fresh()?;
    let before = Instant::now();
    let (read, at) = decode(&state, &mut into, &mut InputSide::none(), &|_| true)
        .map_err(|fault| format!("state: {fault:?}"))?;
    let decode_ns = elapsed_ns(before);
    Ok(StateCost {
        aircraft: config.load.aircraft,
        cutoffs,
        bytes: u64::try_from(state.len()).unwrap_or(u64::MAX),
        encode_ns,
        step_ns,
        record_bytes,
        hash_ns,
        decode_ns,
        resident_before_kib,
        resident_peak_kib,
        peak_reset,
        same: encode(&into, &read, at)? == state,
    })
}

impl StateCost {
    pub fn text(&self) -> String {
        let millis = crate::scale_recovery::millis_text;
        format!(
            "state_parts\ttracker, surveillance, alerts, flights, presentation\nstate_aircraft\t{}\nstate_cutoff\t{}\n\
             state_bytes\t{}\nstate_encode_ms\t{} (no digest)\nstate_step_ms\t{}\nstate_record_bytes\t{}\n\
             state_hash_ms\t{}\n\
             state_decode_ms\t{}\nstate_resident_before_kib\t{}\nstate_resident_peak_kib\t{}{}\n\
             state_same\t{}",
            self.aircraft,
            self.cutoffs,
            self.bytes,
            millis(self.encode_ns),
            millis(self.step_ns),
            self.record_bytes,
            millis(self.hash_ns),
            millis(self.decode_ns),
            self.resident_before_kib,
            self.resident_peak_kib,
            if self.peak_reset {
                ""
            } else {
                " (the whole run's peak)"
            },
            self.same,
        )
    }
}

#[cfg(test)]
#[path = "scale_state_tests.rs"]
mod tests;
