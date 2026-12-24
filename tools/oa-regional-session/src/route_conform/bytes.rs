//! The session's route conformance as bytes (OA-REG-153): each track's memory, the strip's lines
//! and the counts. The setup, and what is made from it, are the run's and come from the caller.

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_route_conform::{conform_mem_decode, conform_mem_encode};

/// The most bytes of one name on a strip line.
const NAME_BYTES: usize = 32;

impl RouteConform {
    /// Appends what one cutoff leaves for the next.
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let RouteConform {
            setup: _,
            conformer: _,
            max_tracks: _,
            slots,
            // Scratch: each cutoff clears the three before it uses them.
            candidates: _,
            scratch: _,
            after_vectors: _,
            cutoff,
            last,
            status,
            // Scratch: each cutoff clears it first and reads it into `status`.
            changed_now: _,
            not_judged,
            totals,
            no_association,
            refused_too_long,
            put_off_total,
            table_full,
            raised_notes,
        } = self;
        enc.usize(slots.len());
        for (address, slot) in slots {
            enc.u32(*address);
            slot_encode(slot, enc);
        }
        enc.u64(*cutoff);
        work_encode(last, enc);
        status_encode(status, enc);
        for count in not_judged {
            enc.u64(*count);
        }
        totals_encode(totals, enc);
        enc.u64(*no_association);
        enc.u64(*refused_too_long);
        enc.u64(*put_off_total);
        enc.u64(*table_full);
        enc.usize(raised_notes.len());
        for note in raised_notes {
            note_encode(note, enc);
        }
    }

    /// Reads what [`RouteConform::encode`] wrote into one made with the same setup and tracks.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.slots.clear();
        for _ in 0..dec.len(self.max_tracks, "route.slots")? {
            let address = dec.u32()?;
            let new = self.slots.insert(address, slot_decode(dec)?).is_none();
            refuse_unless(new, "route.slots")?;
        }
        self.cutoff = dec.u64()?;
        self.last = work_decode(dec)?;
        self.status = status_decode(dec, self.max_tracks)?;
        self.not_judged = dec.u64s()?;
        self.totals = totals_decode(dec)?;
        self.no_association = dec.u64()?;
        self.refused_too_long = dec.u64()?;
        self.put_off_total = dec.u64()?;
        self.table_full = dec.u64()?;
        self.raised_notes.clear();
        for _ in 0..dec.len(RAISED_NOTES, "route.notes")? {
            self.raised_notes.push(note_decode(dec)?);
        }
        Ok(())
    }
}

fn slot_encode(slot: &Slot, enc: &mut Enc) {
    let Slot {
        mem,
        seen_ns,
        has_seen,
        turn,
        raised_turn,
        version,
        alert,
    } = slot;
    conform_mem_encode(mem, enc);
    enc.i64(*seen_ns);
    enc.bool(*has_seen);
    enc.u64(*turn);
    enc.u64(*raised_turn);
    enc.u64(*version);
    enc.bool(*alert);
}

fn slot_decode(dec: &mut Dec<'_>) -> Result<Slot, CodecError> {
    Ok(Slot {
        mem: conform_mem_decode(dec)?,
        seen_ns: dec.i64()?,
        has_seen: dec.bool()?,
        turn: dec.u64()?,
        raised_turn: dec.u64()?,
        version: dec.u64()?,
        alert: dec.bool()?,
    })
}

fn work_encode(work: &CutoffWork, enc: &mut Enc) {
    let CutoffWork {
        judged,
        put_off,
        unassociated,
        alerts,
        on_ground,
    } = work;
    for value in [judged, put_off, unassociated, alerts, on_ground] {
        enc.u32(*value);
    }
}

fn work_decode(dec: &mut Dec<'_>) -> Result<CutoffWork, CodecError> {
    Ok(CutoffWork {
        judged: dec.u32()?,
        put_off: dec.u32()?,
        unassociated: dec.u32()?,
        alerts: dec.u32()?,
        on_ground: dec.u32()?,
    })
}

fn status_encode(status: &RouteStatus, enc: &mut Enc) {
    let RouteStatus {
        raised,
        changed,
        put_off,
    } = status;
    for names in [raised, changed] {
        enc.usize(names.len());
        for name in names {
            enc.usize(name.len());
            enc.raw(name.as_bytes());
        }
    }
    enc.u32(*put_off);
}

fn status_decode(dec: &mut Dec<'_>, max: usize) -> Result<RouteStatus, CodecError> {
    let names = |dec: &mut Dec<'_>| {
        let mut names = Vec::new();
        for _ in 0..dec.len(max, "route.status")? {
            let len = dec.len(NAME_BYTES, "route.status")?;
            let name = core::str::from_utf8(dec.rest(len)?)
                .map_err(|_| CodecError::BadValue("route.status"))?;
            names.push(name.to_owned());
        }
        Ok::<_, CodecError>(names)
    };
    Ok(RouteStatus {
        raised: names(dec)?,
        changed: names(dec)?,
        put_off: dec.u32()?,
    })
}

fn totals_encode(totals: &ConformTotals, enc: &mut Enc) {
    let ConformTotals {
        judged_no_alert,
        judged_off_route,
        raised,
        ended_cleared,
        ended_route_changed,
        not_judged,
    } = totals;
    for value in [
        judged_no_alert,
        judged_off_route,
        raised,
        ended_cleared,
        ended_route_changed,
    ] {
        enc.u64(*value);
    }
    for count in not_judged {
        enc.u64(*count);
    }
}

fn totals_decode(dec: &mut Dec<'_>) -> Result<ConformTotals, CodecError> {
    Ok(ConformTotals {
        judged_no_alert: dec.u64()?,
        judged_off_route: dec.u64()?,
        raised: dec.u64()?,
        ended_cleared: dec.u64()?,
        ended_route_changed: dec.u64()?,
        not_judged: dec.u64s()?,
    })
}

fn note_encode(note: &RaisedNote, enc: &mut Enc) {
    let RaisedNote {
        cutoff,
        address,
        lat_e7,
        lon_e7,
        distance_m,
        route,
    } = note;
    enc.u64(*cutoff);
    enc.u32(*address);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.u32(*distance_m);
    enc.usize(route.len());
    for (lat, lon, after_vectors) in route {
        enc.i32(*lat);
        enc.i32(*lon);
        enc.bool(*after_vectors);
    }
}

fn note_decode(dec: &mut Dec<'_>) -> Result<RaisedNote, CodecError> {
    let mut note = RaisedNote {
        cutoff: dec.u64()?,
        address: dec.u32()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        distance_m: dec.u32()?,
        route: Vec::new(),
    };
    for _ in 0..dec.len(MAX_ROUTE_POINTS, "route.notes")? {
        note.route.push((dec.i32()?, dec.i32()?, dec.bool()?));
    }
    Ok(note)
}

#[cfg(test)]
#[path = "bytes_tests.rs"]
mod tests;
