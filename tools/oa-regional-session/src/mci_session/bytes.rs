//! The mode C intruder alert's state as bytes (OA-REG-153): the pairs alerted in the last frame,
//! which the next counts its new ones against, and the run's totals.

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

impl MciSession {
    /// Appends what one frame leaves for the next.
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let MciSession {
            config: _,
            // Each frame starts both again.
            frame: _,
            current: _,
            totals,
            previous,
            // Scratch, emptied by the frame before it uses them.
            controlled: _,
            untracked: _,
            worst: _,
            claims: _,
            skipped: _,
            bands: _,
            order: _,
            pair_budget: _,
        } = self;
        enc.usize(previous.len());
        for (controlled, untracked) in previous {
            enc.u32(*controlled);
            enc.u32(*untracked);
        }
        totals_encode(totals, enc);
    }

    /// Reads what [`MciSession::encode`] wrote into a session made with the same config.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.previous.clear();
        for _ in 0..dec.len(dec.remaining() / 8, "mci.previous")? {
            self.previous.push((dec.u32()?, dec.u32()?));
        }
        self.totals = totals_decode(dec)?;
        Ok(())
    }
}

fn counts_encode(counts: &Counts, enc: &mut Enc) {
    let Counts {
        clear,
        inside,
        entering,
        not_judged,
    } = counts;
    for value in [clear, inside, entering].into_iter().chain(not_judged) {
        enc.u32(*value);
    }
}

fn counts_decode(dec: &mut Dec<'_>) -> Result<Counts, CodecError> {
    Ok(Counts {
        clear: dec.u32()?,
        inside: dec.u32()?,
        entering: dec.u32()?,
        not_judged: dec.u32s()?,
    })
}

fn totals_encode(totals: &MciTotals, enc: &mut Enc) {
    let MciTotals {
        frames,
        controlled,
        controlled_peak,
        pairs_formed,
        pairs_screened_out,
        pairs,
        pairs_not_judged,
        pairs_horizontal_only,
        frames_budget_hit,
        untracked,
        plan_mix,
        controlled_poor,
        velocity_unknown,
        alerts_dropped,
        unavailable_frames,
        inside_frames,
        entering_frames,
        episodes,
        episodes_inside,
        peak_alerts,
        peak_second,
        skipped_neighbour_marks,
        over_cap_judged,
        over_cap_alerts,
        over_cap_extra_alerts,
        r95_bins,
        r95_max_m,
    } = totals;
    for counts in [controlled, untracked, pairs_not_judged] {
        counts_encode(counts, enc);
    }
    enc.u32(*controlled_peak);
    enc.u32(*peak_alerts);
    for value in [
        frames,
        pairs_formed,
        pairs_screened_out,
        pairs,
        pairs_horizontal_only,
        frames_budget_hit,
        controlled_poor,
        velocity_unknown,
        alerts_dropped,
        unavailable_frames,
        inside_frames,
        entering_frames,
        episodes,
        episodes_inside,
        peak_second,
        skipped_neighbour_marks,
        over_cap_judged,
        over_cap_alerts,
        over_cap_extra_alerts,
    ]
    .into_iter()
    .chain(plan_mix)
    {
        enc.u64(*value);
    }
    for bins in r95_bins {
        enc.usize(bins.len());
        for count in bins {
            enc.u64(*count);
        }
    }
    for metres in r95_max_m {
        enc.f64(*metres);
    }
}

fn totals_decode(dec: &mut Dec<'_>) -> Result<MciTotals, CodecError> {
    let controlled = counts_decode(dec)?;
    let untracked = counts_decode(dec)?;
    let pairs_not_judged = counts_decode(dec)?;
    let mut totals = MciTotals {
        controlled,
        untracked,
        pairs_not_judged,
        controlled_peak: dec.u32()?,
        peak_alerts: dec.u32()?,
        frames: dec.u64()?,
        pairs_formed: dec.u64()?,
        pairs_screened_out: dec.u64()?,
        pairs: dec.u64()?,
        pairs_horizontal_only: dec.u64()?,
        frames_budget_hit: dec.u64()?,
        controlled_poor: dec.u64()?,
        velocity_unknown: dec.u64()?,
        alerts_dropped: dec.u64()?,
        unavailable_frames: dec.u64()?,
        inside_frames: dec.u64()?,
        entering_frames: dec.u64()?,
        episodes: dec.u64()?,
        episodes_inside: dec.u64()?,
        peak_second: dec.u64()?,
        skipped_neighbour_marks: dec.u64()?,
        over_cap_judged: dec.u64()?,
        over_cap_alerts: dec.u64()?,
        over_cap_extra_alerts: dec.u64()?,
        plan_mix: dec.u64s()?,
        r95_bins: Default::default(),
        r95_max_m: Default::default(),
    };
    for bins in &mut totals.r95_bins {
        for _ in 0..dec.len(R95_BINS, "mci.r95_bins")? {
            bins.push(dec.u64()?);
        }
    }
    for metres in &mut totals.r95_max_m {
        *metres = dec.f64()?;
    }
    Ok(totals)
}
