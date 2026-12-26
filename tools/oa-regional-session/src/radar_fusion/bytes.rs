//! What a session holds of its radars as bytes (OA-REG-158): the fusion, the watch of the radars'
//! losses and clocks, the counts, and the paths in the primary returns. Read into a session that
//! was given the same site table and options.

use super::*;
use crate::adsb_check::bytes::{clock_says_decode, clock_says_encode};
use crate::state_column::{column_decode, column_encode, option_decode, option_encode};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_track::fusion::{fusion_decode, fusion_encode};

impl SessionRadar {
    /// The fusion, for a test of what a state cuts through.
    #[cfg(test)]
    pub(crate) fn fusion(&self) -> &Fusion {
        &self.fusion
    }

    /// Appends the radars' state. `Err` names a table that has grown over its bound.
    pub(crate) fn state_encode(&self, enc: &mut Enc) -> Result<(), &'static str> {
        let SessionRadar {
            losses,
            ledger_seen,
            fusion,
            // Of the site table, which the digest below is of.
            sites: _,
            options,
            counts,
            sites_sha256,
            // `note_altitude_reports` and `note_radar_altitudes` take it, fill it and put it back.
            altitude_scratch: _,
            offered,
            // `note_fused_callsigns` fills both and clears them before it puts them back.
            begun: _,
            same_time: _,
            targets,
            #[cfg(test)]
                test_notices: _,
            #[cfg(test)]
                test_applied: _,
        } = self;
        // The places, heights and error figures of the radars are the table's.
        enc.raw(sites_sha256);
        enc.bool(options.registration);
        enc.bool(options.primary_paths);
        fusion_encode(fusion, enc).map_err(|e| match e {
            CodecError::BadValue(name) => name,
            _ => "radar fusion",
        })?;
        losses_encode(losses, enc);
        #[rustfmt::skip]
        let LedgerStep {
            adsb_offered, plots_offered, adsb_unexplained, plots_unexplained, plots_applied,
            drill_dropped,
        } = ledger_seen;
        for n in [
            adsb_offered,
            plots_offered,
            adsb_unexplained,
            plots_unexplained,
        ] {
            enc.u64(*n);
        }
        enc.u64(*plots_applied);
        enc.u64(*drill_dropped);
        let OfferCounts { plots, not_plots } = counts;
        enc.u64(*plots);
        enc.u64(*not_plots);
        column_encode(enc, offered, |enc, o| {
            let OfferedCallsign {
                address,
                source_ns,
                lat_lon_e7,
                callsign,
                applied: _,
            } = o;
            enc.u32(address);
            enc.i64(source_ns);
            enc.i32(lat_lon_e7.0);
            enc.i32(lat_lon_e7.1);
            option_encode(enc, callsign, |enc, c| enc.raw(&c));
        });
        if let Some(targets) = targets {
            targets.state_encode(enc);
        }
        Ok(())
    }

    /// Reads what [`SessionRadar::state_encode`] wrote. After a refusal the session is not run.
    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        refuse_unless(dec.arr::<32>()? == self.sites_sha256, "radar.sites")?;
        refuse_unless(
            dec.bool()? == self.options.registration,
            "radar.registration",
        )?;
        refuse_unless(
            dec.bool()? == self.options.primary_paths,
            "radar.primary_paths",
        )?;
        fusion_decode(&mut self.fusion, dec)?;
        losses_decode(&mut self.losses, dec)?;
        self.ledger_seen = LedgerStep {
            adsb_offered: dec.u64()?,
            plots_offered: dec.u64()?,
            adsb_unexplained: dec.u64()?,
            plots_unexplained: dec.u64()?,
            plots_applied: dec.u64()?,
            drill_dropped: dec.u64()?,
        };
        self.counts = OfferCounts {
            plots: dec.u64()?,
            not_plots: dec.u64()?,
        };
        let any = 0..=usize::MAX;
        column_decode(dec, &mut self.offered, any, "radar.offered", |dec| {
            Ok(OfferedCallsign {
                address: dec.u32()?,
                source_ns: dec.i64()?,
                lat_lon_e7: (dec.i32()?, dec.i32()?),
                callsign: option_decode(dec, |dec| dec.arr())?,
                applied: false,
            })
        })?;
        match self.targets.as_mut() {
            Some(targets) => targets.state_decode(dec),
            None => Ok(()),
        }
    }
}

fn shown_encode(enc: &mut Enc, shown: Shown) {
    let Shown { held_ns, on } = shown;
    option_encode(enc, held_ns, Enc::i64);
    enc.bool(on);
}

fn shown_decode(dec: &mut Dec<'_>) -> Result<Shown, CodecError> {
    Ok(Shown {
        held_ns: option_decode(dec, Dec::i64)?,
        on: dec.bool()?,
    })
}

fn losses_encode(losses: &LossWatch, enc: &mut Enc) {
    #[rustfmt::skip]
    let LossWatch {
        sources, clocks, adsb_late, backlog, since_ns, started_ns, now_ns,
    } = losses;
    column_encode(enc, sources, |enc, source| {
        #[rustfmt::skip]
        let LossSource {
            refused, seen, now, before, line, early, excused,
        } = source;
        enc.u64(refused);
        seen.iter().for_each(|n| enc.u64(*n));
        now.iter().chain(&before).for_each(|n| enc.u32(*n));
        shown_encode(enc, line);
        enc.u64(early);
        enc.u64(excused);
    });
    column_encode(enc, clocks, |enc, clock| {
        let ClockWatch {
            plots,
            least_ms,
            old,
            says,
        } = clock;
        plots.iter().chain(&least_ms).for_each(|n| enc.u32(*n));
        shown_encode(enc, old);
        clock_says_encode(enc, says);
    });
    enc.bool(*adsb_late);
    shown_encode(enc, *backlog);
    enc.i64(*since_ns);
    option_encode(enc, *started_ns, Enc::i64);
    enc.i64(*now_ns);
}

fn losses_decode(losses: &mut LossWatch, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let rows = losses.sources.len();
    column_decode(
        dec,
        &mut losses.sources,
        rows..=rows,
        "radar.sources",
        |dec| {
            Ok(LossSource {
                refused: dec.u64()?,
                seen: dec.u64s()?,
                now: dec.u32s()?,
                before: dec.u32s()?,
                line: shown_decode(dec)?,
                early: dec.u64()?,
                excused: dec.u64()?,
            })
        },
    )?;
    let rows = losses.clocks.len();
    column_decode(
        dec,
        &mut losses.clocks,
        rows..=rows,
        "radar.clocks",
        |dec| {
            Ok(ClockWatch {
                plots: dec.u32s()?,
                least_ms: dec.u32s()?,
                old: shown_decode(dec)?,
                says: clock_says_decode(dec)?,
            })
        },
    )?;
    losses.adsb_late = dec.bool()?;
    losses.backlog = shown_decode(dec)?;
    losses.since_ns = dec.i64()?;
    losses.started_ns = option_decode(dec, Dec::i64)?;
    losses.now_ns = dec.i64()?;
    Ok(())
}
