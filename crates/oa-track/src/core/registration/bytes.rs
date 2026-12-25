//! A radar's registration estimate as bytes (OA-REG-158): the estimate, its counts, the suspect
//! state and every reference slot. Core (pure).

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

impl RegState {
    /// Appends the estimator.
    pub fn encode(&self, enc: &mut Enc) {
        let RegState {
            range_m,
            var_range_m2,
            az_deg,
            var_az_deg2,
            t_ns,
            used,
            rejected,
            clamped,
            building,
            inconsistent,
            resets,
            ignored,
            suspect_events,
            suspect,
            suspect_held,
            suspect_cleared,
            suspect_raised_ns,
            suspect_episode_ns,
            rate_clipped,
            widened,
            not_converging,
            not_converging_events,
            gate_n_r,
            gate_side_r,
            gate_n_a,
            gate_side_a,
            births,
            quiet_ns,
            sup_n,
            sup_mean_r,
            sup_m2_r,
            sup_mean_a,
            sup_m2_a,
            sup_var_r,
            sup_var_a,
            anchor,
            limited_until_ns,
            in_use_ns,
            rate_t_ns,
            rate0_range_m,
            rate0_az_deg,
            refs,
            // Written from the slots by each agreement test before it reads them.
            scratch: _,
            // The scan period's: the reader's must be the same.
            stale_ns,
            cs_r,
            cs_a,
            cs_n,
            cs_sum_r,
            cs_sum_a,
            cs_var_r,
            cs_var_a,
        } = self;
        enc.i64(*stale_ns);
        for value in [range_m, var_range_m2, az_deg, var_az_deg2] {
            enc.f64(*value);
        }
        for value in [
            used,
            rejected,
            clamped,
            building,
            inconsistent,
            resets,
            ignored,
            suspect_events,
            suspect_held,
            suspect_cleared,
            rate_clipped,
            widened,
            not_converging_events,
        ] {
            enc.u64(*value);
        }
        for value in [
            t_ns,
            suspect_raised_ns,
            suspect_episode_ns,
            quiet_ns,
            limited_until_ns,
            in_use_ns,
            rate_t_ns,
        ]
        .into_iter()
        .chain(births)
        {
            enc.i64(*value);
        }
        enc.bool(*suspect);
        enc.bool(*not_converging);
        enc.u32(*gate_n_r);
        enc.u8(u8::from_le_bytes(i8::to_le_bytes(*gate_side_r)));
        enc.u32(*gate_n_a);
        enc.u8(u8::from_le_bytes(i8::to_le_bytes(*gate_side_a)));
        enc.u32(*sup_n);
        for value in [
            sup_mean_r,
            sup_m2_r,
            sup_mean_a,
            sup_m2_a,
            sup_var_r,
            sup_var_a,
            rate0_range_m,
            rate0_az_deg,
        ] {
            enc.f64(*value);
        }
        enc.bool(anchor.is_some());
        if let Some((t_ns, estimate)) = anchor {
            enc.i64(*t_ns);
            estimate_encode(estimate, enc);
        }
        enc.usize(refs.len());
        for slot in refs {
            ref_encode(slot, enc);
        }
        cusum_encode(cs_r, enc);
        cusum_encode(cs_a, enc);
        enc.u32(*cs_n);
        for value in [cs_sum_r, cs_sum_a, cs_var_r, cs_var_a] {
            enc.f64(*value);
        }
    }

    /// Reads what [`RegState::encode`] wrote into an estimator made with the same slots and scan
    /// period.
    pub fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        refuse_unless(dec.i64()? == self.stale_ns, "registration.scan")?;
        [
            self.range_m,
            self.var_range_m2,
            self.az_deg,
            self.var_az_deg2,
        ] = dec.f64s()?;
        [
            self.used,
            self.rejected,
            self.clamped,
            self.building,
            self.inconsistent,
            self.resets,
            self.ignored,
            self.suspect_events,
            self.suspect_held,
            self.suspect_cleared,
            self.rate_clipped,
            self.widened,
            self.not_converging_events,
        ] = dec.u64s()?;
        [
            self.t_ns,
            self.suspect_raised_ns,
            self.suspect_episode_ns,
            self.quiet_ns,
            self.limited_until_ns,
            self.in_use_ns,
            self.rate_t_ns,
        ] = dec.i64s()?;
        self.births = dec.i64s()?;
        self.suspect = dec.bool()?;
        self.not_converging = dec.bool()?;
        self.gate_n_r = dec.u32()?;
        self.gate_side_r = i8::from_le_bytes([dec.u8()?]);
        self.gate_n_a = dec.u32()?;
        self.gate_side_a = i8::from_le_bytes([dec.u8()?]);
        self.sup_n = dec.u32()?;
        [
            self.sup_mean_r,
            self.sup_m2_r,
            self.sup_mean_a,
            self.sup_m2_a,
            self.sup_var_r,
            self.sup_var_a,
            self.rate0_range_m,
            self.rate0_az_deg,
        ] = dec.f64s()?;
        self.anchor = if dec.bool()? {
            Some((dec.i64()?, estimate_decode(dec)?))
        } else {
            None
        };
        refuse_unless(dec.usize()? == self.refs.len(), "registration.refs")?;
        for slot in &mut self.refs {
            *slot = ref_decode(dec)?;
        }
        self.cs_r = cusum_decode(dec)?;
        self.cs_a = cusum_decode(dec)?;
        self.cs_n = dec.u32()?;
        [self.cs_sum_r, self.cs_sum_a, self.cs_var_r, self.cs_var_a] = dec.f64s()?;
        Ok(())
    }
}

fn cusum_encode(cusum: &Cusum, enc: &mut Enc) {
    let Cusum { pos, neg } = cusum;
    enc.f64(*pos);
    enc.f64(*neg);
}

fn cusum_decode(dec: &mut Dec<'_>) -> Result<Cusum, CodecError> {
    Ok(Cusum {
        pos: dec.f64()?,
        neg: dec.f64()?,
    })
}

fn estimate_encode(estimate: &Estimate, enc: &mut Enc) {
    let Estimate {
        range_m,
        var_range_m2,
        az_deg,
        var_az_deg2,
        used,
        rejected,
        clamped,
        resets,
        cs_r,
        cs_a,
        cs: (n, sum_r, sum_a, var_r, var_a),
    } = estimate;
    for value in [range_m, var_range_m2, az_deg, var_az_deg2] {
        enc.f64(*value);
    }
    for value in [used, rejected, clamped, resets] {
        enc.u64(*value);
    }
    cusum_encode(cs_r, enc);
    cusum_encode(cs_a, enc);
    enc.u32(*n);
    for value in [sum_r, sum_a, var_r, var_a] {
        enc.f64(*value);
    }
}

fn estimate_decode(dec: &mut Dec<'_>) -> Result<Estimate, CodecError> {
    Ok(Estimate {
        range_m: dec.f64()?,
        var_range_m2: dec.f64()?,
        az_deg: dec.f64()?,
        var_az_deg2: dec.f64()?,
        used: dec.u64()?,
        rejected: dec.u64()?,
        clamped: dec.u64()?,
        resets: dec.u64()?,
        cs_r: cusum_decode(dec)?,
        cs_a: cusum_decode(dec)?,
        cs: (dec.u32()?, dec.f64()?, dec.f64()?, dec.f64()?, dec.f64()?),
    })
}

fn ref_encode(slot: &RegRef, enc: &mut Enc) {
    let RegRef {
        key,
        n,
        t_ns,
        range_m,
        az_deg,
        var_range_m2,
        var_az_deg2,
        seeded,
        stable,
        block_n,
        block_mean_r,
        block_m2_r,
        block_mean_a,
        block_m2_a,
    } = slot;
    enc.u32(*key);
    enc.u32(*n);
    enc.i64(*t_ns);
    for value in [range_m, az_deg, var_range_m2, var_az_deg2] {
        enc.f64(*value);
    }
    enc.bool(*seeded);
    enc.bool(*stable);
    enc.u8(*block_n);
    for value in [block_mean_r, block_m2_r, block_mean_a, block_m2_a] {
        enc.f32(*value);
    }
}

fn ref_decode(dec: &mut Dec<'_>) -> Result<RegRef, CodecError> {
    Ok(RegRef {
        key: dec.u32()?,
        n: dec.u32()?,
        t_ns: dec.i64()?,
        range_m: dec.f64()?,
        az_deg: dec.f64()?,
        var_range_m2: dec.f64()?,
        var_az_deg2: dec.f64()?,
        seeded: dec.bool()?,
        stable: dec.bool()?,
        block_n: dec.u8()?,
        block_mean_r: dec.f32()?,
        block_m2_r: dec.f32()?,
        block_mean_a: dec.f32()?,
        block_m2_a: dec.f32()?,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    fn made() -> RegState {
        reg_new_with(16, 4 * S)
    }

    /// One second of residuals from eight aircraft in turn, biased 80 m and 0.3 degrees, with a
    /// second 900 m step from 60 s on.
    fn step(r: &mut RegState, i: i64) -> (RegOutcome, RegSample) {
        let key = 100 + u32::try_from(i % 8).unwrap();
        let wobble = (i % 5) as f64 - 2.0;
        let jump = if i >= 60 { 900.0 } else { 0.0 };
        let z = Residual {
            range_m: 80.0 + 3.0 * wobble + jump,
            var_range_m2: 900.0,
            az_deg: 0.3 + 0.002 * wobble,
            var_az_deg2: 0.01,
        };
        reg_note_birth(r, i * S);
        let outcome = reg_offer(r, i * S, key, &z);
        (outcome, reg_sample(r, i * S))
    }

    fn bytes(r: &RegState) -> Vec<u8> {
        let mut enc = Enc::new();
        r.encode(&mut enc);
        enc.bytes
    }

    fn read(bytes: &[u8], mut into: RegState) -> Result<RegState, CodecError> {
        let mut dec = Dec::new(bytes);
        into.decode(&mut dec)?;
        dec.finish()?;
        Ok(into)
    }

    // Derivation: at 30 s the reference slots are part filled; the 60 s after fill them, move the
    // estimate and, from the step at 60 s, gate and reject.
    // REQ: OA-REG-158
    #[test]
    fn a_registration_read_back_estimates_what_the_written_one_does() {
        let mut r = made();
        for i in 0..30 {
            step(&mut r, i);
        }
        let written = bytes(&r);
        let mut back = read(&written, made()).unwrap();
        assert!(bytes(&back) == written);
        for i in 30..90 {
            assert_eq!(step(&mut back, i), step(&mut r, i), "{i} s");
            assert!(bytes(&back) == bytes(&r), "{i} s");
        }
        assert!(r.used > 0);
        let other = read(&written, reg_new_with(8, 4 * S));
        assert_eq!(other.err(), Some(CodecError::BadValue("registration.refs")));
        let other = read(&written, reg_new_with(16, 5 * S));
        assert_eq!(other.err(), Some(CodecError::BadValue("registration.scan")));
        let cut = written.len() - 1;
        let refused = read(&written[..cut], made());
        assert_eq!(refused.err(), Some(CodecError::Truncated));
    }
}
