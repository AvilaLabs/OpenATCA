//! The record of what the fusion applied, for a check that compares the two sources (OA-TRK-452).
//!
//! Off unless [`fusion_enable_check_events`] is called, and then it only copies: it reads and
//! changes no decision, no counter and no output row of the fusion. Each direct ADS-B report the tracker
//! took, each radar plot the fusion assigned to an address-keyed track (or refused as too far
//! from the track its Mode S address names), and each applied to a radar-only track, is appended in the order
//! and at the time the fusion applied it, to a table reserved once. A caller drains it with
//! [`fusion_check_events`] and [`fusion_clear_check_events`] after each advance. An event that
//! does not fit is counted in [`fusion_check_events_lost`], never dropped silently.

use super::bytes::{read_list, same, write_list, Field};
use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

/// One thing the fusion applied. Plain data (A1); A7.2: 80 bytes, held in one table reserved at
/// start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CheckEvent {
    /// A direct ADS-B report that reached the tracker, taken or not, at its own time.
    Adsb(Measurement),
    /// A radar plot assigned to the address-keyed track `key`, with how it was assigned
    /// ([`HOW_HARD`] or [`HOW_ASSOC`], with [`HOW_UNAPPLIED`] added when the tracker did not take
    /// it, as for an addressed plot the fusion's own gate refused as too far from the track: the
    /// plot is still the radar's sighting of that aircraft) and the source ordinal of the radar.
    Plot {
        key: u32,
        radar: u16,
        how: u8,
        plot: RadarPlot,
    },
    /// A radar plot applied to a radar-only track. It names no aircraft; a second track of one that
    /// also reports is told by such plots alone.
    Lone { radar: u16, plot: RadarPlot },
}

/// The table and its loss count. A7.2: cold struct (one per fusion that has the record on).
#[derive(Debug)]
pub(super) struct CheckEvents {
    events: Vec<CheckEvent>,
    capacity: usize,
    lost: u64,
}

impl CheckEvents {
    pub(super) fn write(&self, enc: &mut Enc) -> Result<(), CodecError> {
        let CheckEvents {
            events,
            capacity,
            lost,
        } = self;
        (*capacity, *lost).write(enc);
        write_list(events, *capacity, "fusion.check_events", enc)
    }

    pub(super) fn read(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        same(self.capacity, "fusion.check_events", dec)?;
        self.lost = dec.u64()?;
        read_list(&mut self.events, self.capacity, "fusion.check_events", dec)
    }
}

/// Turns the record on with room for `capacity` events, reserved now. Calling it again replaces
/// the table. A capacity of 0 turns the record off.
pub fn fusion_enable_check_events(f: &mut Fusion, capacity: usize) {
    f.check_events = (capacity > 0).then(|| {
        Box::new(CheckEvents {
            events: Vec::with_capacity(capacity),
            capacity,
            lost: 0,
        })
    });
}

/// The events applied since the record was last cleared, oldest first; empty with it off.
pub fn fusion_check_events(f: &Fusion) -> &[CheckEvent] {
    f.check_events.as_ref().map_or(&[], |c| c.events.as_slice())
}

/// Empties the record, which keeps its room.
pub fn fusion_clear_check_events(f: &mut Fusion) {
    if let Some(c) = f.check_events.as_mut() {
        c.events.clear();
    }
}

/// The events that did not fit since the record was turned on; 0 with it off.
pub fn fusion_check_events_lost(f: &Fusion) -> u64 {
    f.check_events.as_ref().map_or(0, |c| c.lost)
}

/// Bytes the record reserves (zero with it off).
pub fn fusion_check_events_bytes(f: &Fusion) -> usize {
    f.check_events.as_ref().map_or(0, |c| {
        core::mem::size_of::<CheckEvents>().saturating_add(
            c.events
                .capacity()
                .saturating_mul(core::mem::size_of::<CheckEvent>()),
        )
    })
}

/// Writes the pages of the table reserved by capacity alone (see [`fusion_prefault`]); adds to
/// `acc` as [`touch_spare`] does.
pub(super) fn prefault(f: &mut Fusion, acc: &mut (usize, usize)) {
    if let Some(c) = f.check_events.as_mut() {
        touch_spare(&mut c.events, acc);
    }
}

fn push(f: &mut Fusion, event: CheckEvent) {
    let Some(c) = f.check_events.as_mut() else {
        return;
    };
    if c.events.len() >= c.capacity {
        c.lost = c.lost.saturating_add(1);
    } else {
        c.events.push(event);
    }
}

/// A direct ADS-B report that reached the tracker. A rebroadcast or a multilateration report is
/// not an aircraft's own statement of where it is, so it is not checked against the radars.
pub(super) fn note_adsb_applied(f: &mut Fusion, m: &Measurement) {
    if !is_direct(m) {
        return;
    }
    push(f, CheckEvent::Adsb(*m));
}

/// A plot assigned to the track `key`, whether or not the tracker took it. With a key above every
/// aircraft address (a radar-only track) one the tracker took is recorded as [`CheckEvent::Lone`].
pub(super) fn note_plot_assigned(f: &mut Fusion, key: u32, radar: usize, how: u8, p: &RadarPlot) {
    if f.check_events.is_none() {
        return;
    }
    let radar = u16::try_from(radar).unwrap_or(u16::MAX);
    if key > MAX_AIRCRAFT_ADDRESS {
        if how < HOW_UNAPPLIED {
            push(f, CheckEvent::Lone { radar, plot: *p });
        }
        return;
    }
    push(
        f,
        CheckEvent::Plot {
            key,
            radar,
            how,
            plot: *p,
        },
    );
}

/// Whether a decision is a plot the fusion's gate refused that the record wants: the record is on
/// and the plot names an aircraft address.
pub(super) fn wants_mismatch(f: &Fusion, dj: &Decision, p: Option<&RadarPlot>) -> bool {
    f.check_events.is_some()
        && dj.kind == D_MISMATCH
        && p.is_some_and(|p| p.addr != NO_ADDR && p.addr <= MAX_AIRCRAFT_ADDRESS)
}

/// A plot the fusion's hard gate refused as too far from the track its address names (or a second
/// such plot of one bucket). Recorded as an assignment the tracker did not take.
pub(super) fn note_mismatched_plot(f: &mut Fusion, dj: &Decision, radar: usize, p: &RadarPlot) {
    if wants_mismatch(f, dj, Some(p)) {
        note_plot_assigned(f, p.addr, radar, HOW_HARD.saturating_add(HOW_UNAPPLIED), p);
    }
}
