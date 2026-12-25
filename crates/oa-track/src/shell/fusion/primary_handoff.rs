//! The primary returns the fusion left, handed to a caller (OA-TRK-492). Shell (B1). Nothing here
//! exists until [`fusion_enable_primary_handoff`]; nothing of the fusion reads it.
//!
//! A plot is handed over once, when its fate is final: after its bucket, if no track took it and no
//! candidate used it. One a candidate used waits until the candidate has become a track, and then
//! it is never handed over, or until the candidate can no longer become one.

use super::bytes::{read_list, record, write_list, Field};
use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

/// Limit: plots waiting for the caller. More are counted and dropped.
pub const UNTAKEN_MAX: usize = 16_384;
/// Limit: plots waiting on a candidate. One more is counted, and is handed over at once although
/// a candidate used it.
pub const HELD_MAX: usize = 8_192;

/// A primary return no track took and no candidate used.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Untaken {
    pub radar: u16,
    pub t_ns: i64,
    /// Slant range, metres.
    pub range_m: f64,
    /// Azimuth clockwise from north, degrees.
    pub az_deg: f64,
}

/// A plot a candidate used, with what the candidate holds of it.
#[derive(Debug, Clone, Copy)]
struct Held {
    plot: Untaken,
    toa_ns: i64,
    lat_e7: i32,
    lon_e7: i32,
    /// The candidate became a track.
    taken: bool,
}

impl Held {
    fn is_plot(&self, radar: u16, p: &RadarPlot) -> bool {
        self.plot == untaken(radar, p)
    }

    fn is_hit(&self, radar: u16, m: &Measurement) -> bool {
        (self.plot.radar, self.toa_ns, self.lat_e7, self.lon_e7)
            == (radar, m.toa_ns, m.lat_e7, m.lon_e7)
    }
}

#[derive(Debug)]
pub(super) struct Handoff {
    ready: Vec<Untaken>,
    held: Vec<Held>,
    lost: u64,
}

fn untaken(radar: u16, p: &RadarPlot) -> Untaken {
    Untaken {
        radar,
        t_ns: p.time_ns,
        range_m: p.range_m,
        az_deg: p.az_deg,
    }
}

fn give(ready: &mut Vec<Untaken>, lost: &mut u64, plot: Untaken) {
    if ready.len() < UNTAKEN_MAX {
        ready.push(plot);
    } else {
        *lost += 1;
    }
}

record! { Held { plot, toa_ns, lat_e7, lon_e7, taken } }

impl Handoff {
    pub(super) fn write(&self, enc: &mut Enc) -> Result<(), CodecError> {
        let Handoff { ready, held, lost } = self;
        lost.write(enc);
        write_list(ready, UNTAKEN_MAX, "fusion.untaken", enc)?;
        write_list(held, HELD_MAX, "fusion.held_plots", enc)
    }

    pub(super) fn read(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.lost = Field::read(dec)?;
        read_list(&mut self.ready, UNTAKEN_MAX, "fusion.untaken", dec)?;
        read_list(&mut self.held, HELD_MAX, "fusion.held_plots", dec)
    }
}

/// Starts the handing over, and reserves its room.
pub fn fusion_enable_primary_handoff(f: &mut Fusion) {
    f.handoff = Some(Box::new(Handoff {
        ready: Vec::with_capacity(UNTAKEN_MAX),
        held: Vec::with_capacity(HELD_MAX),
        lost: 0,
    }));
    f.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(f);
}

/// The plots handed over since [`fusion_clear_untaken`], in the order their fates became final.
pub fn fusion_untaken(f: &Fusion) -> &[Untaken] {
    f.handoff.as_ref().map_or(&[], |h| &h.ready)
}

/// The list of [`fusion_untaken`], for a caller that sorts it where it lies.
pub fn fusion_untaken_mut(f: &mut Fusion) -> &mut [Untaken] {
    f.handoff.as_mut().map_or(&mut [], |h| &mut h.ready)
}

/// Empties the list of [`fusion_untaken`].
pub fn fusion_clear_untaken(f: &mut Fusion) {
    if let Some(h) = f.handoff.as_mut() {
        h.ready.clear();
    }
}

/// Plots that found no room, since the start.
pub fn fusion_untaken_lost(f: &Fusion) -> u64 {
    f.handoff.as_ref().map_or(0, |h| h.lost)
}

/// A candidate of `radar` has started with, or joined, the plot `p`, which it holds as `m`.
pub(super) fn used(f: &mut Fusion, radar: usize, p: &RadarPlot, m: &Measurement) {
    let Some(h) = f.handoff.as_mut().filter(|_| p.primary_only) else {
        return;
    };
    if h.held.len() < HELD_MAX {
        h.held.push(Held {
            plot: untaken(u16::try_from(radar).unwrap_or(u16::MAX), p),
            toa_ns: m.toa_ns,
            lat_e7: m.lat_e7,
            lon_e7: m.lon_e7,
            taken: false,
        });
    } else {
        h.lost += 1;
    }
}

/// The candidate `c` of `radar` has become a track: its plots are the track's.
pub(super) fn confirmed(f: &mut Fusion, radar: usize, c: &Cand) {
    let Some(h) = f.handoff.as_mut() else {
        return;
    };
    let radar = u16::try_from(radar).unwrap_or(u16::MAX);
    for m in c.meas.iter().take(usize::from(c.n)) {
        for held in h.held.iter_mut().filter(|x| x.is_hit(radar, m)) {
            held.taken = true;
        }
    }
}

/// Hands over what the bucket just processed left, and what candidates can no longer use.
pub(super) fn settle(f: &mut Fusion) {
    let Some(h) = f.handoff.as_mut() else {
        return;
    };
    let Handoff { ready, held, lost } = h.as_mut();
    let mut newest = i64::MIN;
    for (r, span) in f.spans.iter().enumerate() {
        let (plots, dec) = source_lists(span, &f.bucket_plots, &f.bucket_dec);
        let radar = u16::try_from(r).unwrap_or(u16::MAX);
        for (j, p) in plots.iter().enumerate() {
            newest = newest.max(p.time_ns);
            let applied = dec.get(j).is_some_and(|d| d.kind == D_APPLY);
            if p.primary_only && !applied && !held.iter().any(|x| x.is_plot(radar, p)) {
                give(ready, lost, untaken(radar, p));
            }
        }
    }
    // A candidate that has not become a track `init_n` scans after a plot of it never will.
    let scans = i64::from(f.cfg.init_n).saturating_add(1);
    held.retain(|x| {
        if x.taken {
            return false;
        }
        let period = f
            .sites
            .get(usize::from(x.plot.radar))
            .map_or(0, |s| s.period_ns);
        let waits = newest <= x.plot.t_ns.saturating_add(scans.saturating_mul(period));
        if !waits {
            give(ready, lost, x.plot);
        }
        waits
    });
}

/// At the end of the run no candidate becomes a track any more.
pub(super) fn flush(f: &mut Fusion) {
    if let Some(h) = f.handoff.as_mut() {
        let Handoff { ready, held, lost } = h.as_mut();
        for x in held.drain(..).filter(|x| !x.taken) {
            give(ready, lost, x.plot);
        }
    }
}

/// Adds the bytes reserved here to `total`. Off, not even the fusion's pointer to it counts.
pub(super) fn count_bytes(f: &Fusion, total: &mut u128) {
    use core::mem::size_of;
    match &f.handoff {
        None => *total = total.saturating_sub(size_of::<Option<Box<Handoff>>>() as u128),
        Some(h) => {
            let bytes = size_of::<Handoff>()
                + h.ready.capacity() * size_of::<Untaken>()
                + h.held.capacity() * size_of::<Held>();
            *total = total.saturating_add(bytes as u128);
        }
    }
}

/// Commits the pages of the room reserved here.
pub(super) fn prefault(f: &mut Fusion, acc: &mut (usize, usize)) {
    if let Some(h) = f.handoff.as_mut() {
        touch_spare(&mut h.ready, acc);
        touch_spare(&mut h.held, acc);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    // Over its bound the list takes no more and counts.
    // REQ: OA-TRK-492
    #[test]
    fn a_full_list_drops_the_plot_and_counts_it() {
        let plot = Untaken {
            radar: 0,
            t_ns: 1,
            range_m: 2.0,
            az_deg: 3.0,
        };
        let (mut ready, mut lost) = (Vec::with_capacity(UNTAKEN_MAX), 0);
        for _ in 0..UNTAKEN_MAX + 2 {
            give(&mut ready, &mut lost, plot);
        }
        assert_eq!((ready.len(), lost), (UNTAKEN_MAX, 2));
    }
}
