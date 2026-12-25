//! A track's per-radar histories, its rejected-plot runs and the pair calibrations as bytes
//! (OA-REG-158). Core (pure).

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

impl TrackSplit {
    /// Appends the record.
    pub fn encode(&self, enc: &mut Enc) {
        let TrackSplit {
            base_ns,
            origin_e7: (lat_e7, lon_e7),
            has_origin,
            slots,
            born,
            taught,
            active,
            calm,
            run,
            unjudged,
            apart,
            freed,
            last_stats,
        } = self;
        enc.i64(*base_ns);
        enc.i32(*lat_e7);
        enc.i32(*lon_e7);
        enc.bool(*has_origin);
        for slot in slots {
            fit_encode(slot, enc);
        }
        enc.u16(*born);
        enc.u16(*taught);
        enc.bool(*active);
        enc.u8(*calm);
        enc.u8(*run);
        enc.u8(*unjudged);
        enc.bool(*apart);
        enc.u16(*freed);
        floats(last_stats, enc);
    }

    /// Reads what [`TrackSplit::encode`] wrote.
    pub fn decode(dec: &mut Dec<'_>) -> Result<TrackSplit, CodecError> {
        let base_ns = dec.i64()?;
        let origin_e7 = (dec.i32()?, dec.i32()?);
        let has_origin = dec.bool()?;
        let mut slots = [FREE_FIT; SPLIT_RADAR_SLOTS];
        for slot in &mut slots {
            *slot = fit_decode(dec)?;
        }
        Ok(TrackSplit {
            base_ns,
            origin_e7,
            has_origin,
            slots,
            born: dec.u16()?,
            taught: dec.u16()?,
            active: dec.bool()?,
            calm: dec.u8()?,
            run: dec.u8()?,
            unjudged: dec.u8()?,
            apart: dec.bool()?,
            freed: dec.u16()?,
            last_stats: dec.f32s()?,
        })
    }
}

impl SplitEvidence {
    /// Appends the record.
    pub fn encode(&self, enc: &mut Enc) {
        let SplitEvidence { runs } = self;
        for run in runs {
            let RejRun {
                radar,
                n,
                period_ms,
                last_ns,
                recs,
            } = run;
            enc.u16(*radar);
            enc.u8(*n);
            enc.u32(*period_ms);
            enc.i64(*last_ns);
            for RejRec { resid, cov } in recs {
                floats(resid, enc);
                floats(cov, enc);
            }
        }
    }

    /// Reads what [`SplitEvidence::encode`] wrote.
    pub fn decode(dec: &mut Dec<'_>) -> Result<SplitEvidence, CodecError> {
        let mut runs = [FREE_RUN; SPLIT_EVIDENCE_RADARS];
        for run in &mut runs {
            run.radar = dec.u16()?;
            run.n = dec.u8()?;
            refuse_unless(run.n <= SPLIT_REJECT_PLOTS, "split.run")?;
            run.period_ms = dec.u32()?;
            run.last_ns = dec.i64()?;
            for rec in &mut run.recs {
                *rec = RejRec {
                    resid: dec.f32s()?,
                    cov: dec.f32s()?,
                };
            }
        }
        Ok(SplitEvidence { runs })
    }
}

impl SplitCals {
    /// Appends the calibrations in use and their counts.
    pub fn encode(&self, enc: &mut Enc) {
        let SplitCals {
            pairs,
            used,
            samples,
            gated,
            table_full,
            later,
            restarts,
            near_centi,
        } = self;
        enc.u64(*samples);
        enc.u64(*gated);
        enc.u64(*table_full);
        enc.u32(*later);
        enc.u16(*restarts);
        enc.u16(*near_centi);
        // The pairs past `used` have never been taken.
        enc.usize(*used);
        for pair in pairs.iter().take(*used) {
            cal_encode(pair, enc);
        }
    }

    /// Reads what [`SplitCals::encode`] wrote in place of what is held.
    pub fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.samples = dec.u64()?;
        self.gated = dec.u64()?;
        self.table_full = dec.u64()?;
        self.later = dec.u32()?;
        self.restarts = dec.u16()?;
        // A run sets the threshold itself; calibrations judged on another are not taken.
        refuse_unless(dec.u16()? == self.near_centi, "split.near_chi2")?;
        self.used = dec.len(SPLIT_CAL_PAIRS, "split.pairs")?;
        self.pairs = [FREE_CAL; SPLIT_CAL_PAIRS];
        for pair in self.pairs.iter_mut().take(self.used) {
            *pair = cal_decode(dec)?;
        }
        Ok(())
    }
}

fn floats(values: &[f32], enc: &mut Enc) {
    for value in values {
        enc.f32(*value);
    }
}

fn fit_encode(fit: &RadarFit, enc: &mut Enc) {
    let RadarFit {
        radar,
        len,
        born,
        fresh,
        quiet,
        period_ms,
        plots,
        bias,
        az_q,
        range_q,
    } = fit;
    enc.u16(*radar);
    enc.u8(*len);
    enc.u16(*born);
    enc.u8(*fresh);
    enc.u8(*quiet);
    enc.u32(*period_ms);
    for PlotRec { t_ms, pos, var } in plots {
        enc.i32(*t_ms);
        floats(pos, enc);
        floats(var, enc);
    }
    floats(bias, enc);
    enc.u16(*az_q);
    enc.u16(*range_q);
}

fn fit_decode(dec: &mut Dec<'_>) -> Result<RadarFit, CodecError> {
    let mut fit = FREE_FIT;
    fit.radar = dec.u16()?;
    fit.len = dec.u8()?;
    refuse_unless(usize::from(fit.len) <= SPLIT_PLOTS, "split.plots")?;
    fit.born = dec.u16()?;
    fit.fresh = dec.u8()?;
    fit.quiet = dec.u8()?;
    fit.period_ms = dec.u32()?;
    for plot in &mut fit.plots {
        *plot = PlotRec {
            t_ms: dec.i32()?,
            pos: dec.f32s()?,
            var: dec.f32s()?,
        };
    }
    fit.bias = dec.f32s()?;
    fit.az_q = dec.u16()?;
    fit.range_q = dec.u16()?;
    Ok(fit)
}

fn cal_encode(cal: &PairCal, enc: &mut Enc) {
    let PairCal {
        lo,
        hi,
        tracks,
        samples,
        gated_run,
        gated_mean,
        restarts,
        theta,
        p,
    } = cal;
    enc.u16(*lo);
    enc.u16(*hi);
    enc.u16(*tracks);
    enc.u32(*samples);
    enc.u8(*gated_run);
    for metres in gated_mean {
        enc.u16(u16::from_le_bytes(i16::to_le_bytes(*metres)));
    }
    enc.u8(*restarts);
    for value in theta.iter().chain(p.iter().flatten()) {
        enc.f64(*value);
    }
}

fn cal_decode(dec: &mut Dec<'_>) -> Result<PairCal, CodecError> {
    let mut cal = FREE_CAL;
    cal.lo = dec.u16()?;
    cal.hi = dec.u16()?;
    cal.tracks = dec.u16()?;
    cal.samples = dec.u32()?;
    cal.gated_run = dec.u8()?;
    for metres in &mut cal.gated_mean {
        *metres = i16::from_le_bytes(u16::to_le_bytes(dec.u16()?));
    }
    cal.restarts = dec.u8()?;
    for value in cal.theta.iter_mut().chain(cal.p.iter_mut().flatten()) {
        *value = dec.f64()?;
    }
    Ok(cal)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    /// The three records of one track.
    struct Held {
        split: TrackSplit,
        evidence: SplitEvidence,
        cals: SplitCals,
    }

    fn made() -> Held {
        Held {
            split: TrackSplit::new(),
            evidence: SplitEvidence::new(),
            cals: SplitCals::new(),
        }
    }

    /// One second: radars 1 and 2 in turn on one aircraft flying east, radar 2 700 m north of
    /// radar 1 from 20 s to 45 s with every fifth second a rejected plot of radar 1.
    fn step(h: &mut Held, i: i64) -> (SplitObs, RejectNote, bool) {
        let radar = u16::from(i % 2 == 0) + 1;
        let off = if radar == 2 && (20..45).contains(&i) {
            700.0
        } else {
            0.0
        };
        let plot = SplitPlot {
            east_m: 100.0 * i as f64,
            north_m: off,
            cov: [400.0, 0.0, 400.0],
            bias: [25.0, 0.0, 25.0],
            range_m: 50_000.0,
            az_deg: f64::from(radar) * 40.0,
        };
        let note = if i % 5 == 0 && (20..45).contains(&i) {
            let rej = SplitReject {
                resid_m: [900.0, 0.0],
                cov: [400.0, 0.0, 400.0],
            };
            h.evidence.note(1, i * S, 4 * S, &rej).0
        } else {
            RejectNote::Unusable
        };
        let seen = h.split.observe_cal(
            (radar, i * S, 4 * S),
            &plot,
            Some(&h.evidence),
            Some(&mut h.cals),
        );
        (seen, note, h.split.is_active())
    }

    fn bytes(h: &Held) -> Vec<u8> {
        let mut enc = Enc::new();
        h.split.encode(&mut enc);
        h.evidence.encode(&mut enc);
        h.cals.encode(&mut enc);
        enc.bytes
    }

    fn read(bytes: &[u8]) -> Result<Held, CodecError> {
        let mut dec = Dec::new(bytes);
        let mut h = made();
        h.split = TrackSplit::decode(&mut dec)?;
        h.evidence = SplitEvidence::decode(&mut dec)?;
        h.cals.decode(&mut dec)?;
        dec.finish()?;
        Ok(h)
    }

    // Derivation: at 30 s the radars have been apart for 10 s, so the split is under test; the
    // 60 s after see the flag up and, with the radars together again, the calibration go on.
    // REQ: OA-REG-158
    #[test]
    fn split_records_read_back_judge_as_the_written_ones_do() {
        let mut h = made();
        for i in 0..30 {
            step(&mut h, i);
        }
        let written = bytes(&h);
        let mut back = read(&written).unwrap();
        assert!(bytes(&back) == written);
        let mut flags = [false; 2];
        for i in 30..90 {
            let seen = step(&mut h, i);
            assert_eq!(step(&mut back, i), seen, "{i} s");
            assert_eq!(back.cals.counts(), h.cals.counts(), "{i} s");
            assert!(bytes(&back) == bytes(&h), "{i} s");
            flags[usize::from(seen.2)] = true;
        }
        assert_eq!(flags, [true, true]);
        assert!(h.cals.counts().pairs > 0);
    }

    // Derivation: the first radar's plot count is at byte 19, after the base, the origin, its
    // flag and the radar; the calibrations' used count is after their counts, 32 bytes in.
    // REQ: OA-REG-158
    #[test]
    fn split_records_that_do_not_fit_are_refused_by_field() {
        let mut enc = Enc::new();
        TrackSplit::new().encode(&mut enc);
        enc.bytes[19] = 9;
        let refused = TrackSplit::decode(&mut Dec::new(&enc.bytes));
        assert_eq!(refused, Err(CodecError::BadValue("split.plots")));
        let mut enc = Enc::new();
        SplitEvidence::new().encode(&mut enc);
        enc.bytes[2] = SPLIT_REJECT_PLOTS + 1;
        let refused = SplitEvidence::decode(&mut Dec::new(&enc.bytes));
        assert_eq!(refused, Err(CodecError::BadValue("split.run")));
        let mut enc = Enc::new();
        SplitCals::new().encode(&mut enc);
        enc.bytes[33] = 2;
        let refused = SplitCals::new().decode(&mut Dec::new(&enc.bytes));
        assert_eq!(refused, Err(CodecError::BadValue("split.pairs")));
        let mut other = SplitCals::new();
        other.set_near_chi2(600.0);
        let mut enc = Enc::new();
        other.encode(&mut enc);
        let refused = SplitCals::new().decode(&mut Dec::new(&enc.bytes));
        assert_eq!(refused, Err(CodecError::BadValue("split.near_chi2")));
    }
}
