//! The record of what the fusion applied to its tracks, for the 3 NM separation mode
//! (OA-CA-090, OA-CA-092) and for what a session keeps of an aircraft's altitude and callsign
//! (OA-REG-098).
//!
//! Off unless [`fusion_enable_applied`] is called, and then it only reads the tracker's counters
//! round each report the fusion gives the tracker: it changes no decision, no counter and no
//! output row. The changes are appended in the order they happen to a table reserved once; a
//! caller drains it after each advance. A change that does not fit is counted, and each caller
//! says what that means for it: the separation mode and the callsigns take nothing they hold as
//! still true; the session's altitudes stand on purpose, since without them no aircraft would have
//! a terrain warning, and the loss is counted there.

use super::bytes::{read_list, same, write_list, Field};
use super::*;
use crate::applied::{report_effect, AppliedReport, AppliedSource, ReportedAltitude, TrackChange};
use crate::types::{TrackerStats, M_LOW_QUALITY, NONE_I32};
use oa_field_codec::{CodecError, Dec, Enc};

/// The table and its loss count. A7.2: cold struct (one per fusion that has the record on).
#[derive(Debug)]
pub(super) struct AppliedLog {
    changes: Vec<TrackChange>,
    capacity: usize,
    lost: u64,
}

impl AppliedLog {
    pub(super) fn write(&self, enc: &mut Enc) -> Result<(), CodecError> {
        let AppliedLog {
            changes,
            capacity,
            lost,
        } = self;
        (*capacity, *lost).write(enc);
        write_list(changes, *capacity, "fusion.applied", enc)
    }

    pub(super) fn read(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        same(self.capacity, "fusion.applied", dec)?;
        self.lost = dec.u64()?;
        read_list(&mut self.changes, self.capacity, "fusion.applied", dec)
    }
}

/// Turns the record on with room for `capacity` changes, reserved now. Calling it again replaces
/// the table. A capacity of 0 turns the record off.
pub fn fusion_enable_applied(f: &mut Fusion, capacity: usize) {
    f.applied_log = (capacity > 0).then(|| {
        Box::new(AppliedLog {
            changes: Vec::with_capacity(capacity),
            capacity,
            lost: 0,
        })
    });
}

/// The changes since the record was last cleared, oldest first, and how many more did not fit;
/// empty with it off.
pub fn fusion_applied(f: &Fusion) -> (&[TrackChange], u64) {
    f.applied_log
        .as_ref()
        .map_or((&[][..], 0), |log| (log.changes.as_slice(), log.lost))
}

/// Empties the record, which keeps its room.
pub fn fusion_clear_applied(f: &mut Fusion) {
    if let Some(log) = f.applied_log.as_mut() {
        log.changes.clear();
        log.lost = 0;
    }
}

/// Writes the pages of the table reserved by capacity alone; adds to `acc` as [`touch_spare`]
/// does.
pub(super) fn prefault(f: &mut Fusion, acc: &mut (usize, usize)) {
    if let Some(log) = f.applied_log.as_mut() {
        touch_spare(&mut log.changes, acc);
    }
}

fn push(f: &mut Fusion, change: TrackChange) {
    let Some(log) = f.applied_log.as_mut() else {
        return;
    };
    if log.changes.len() >= log.capacity {
        log.lost = log.lost.saturating_add(1);
    } else {
        log.changes.push(change);
    }
}

/// The tracker's counters before a report, kept only while the record is on.
pub(super) fn counters_before(f: &Fusion) -> Option<TrackerStats> {
    f.applied_log.is_some().then(|| *tracker_stats(&f.tracker))
}

/// Records what the tracker did with `m`, whose counters before it were `before`. `source` is what
/// an applied report counts as evidence of; `None` for one that is evidence of nothing (a plot
/// that does not carry its track's address).
pub(super) fn note(
    f: &mut Fusion,
    before: Option<TrackerStats>,
    m: &Measurement,
    source: Option<AppliedSource>,
) {
    let Some(before) = before else {
        return;
    };
    let effect = report_effect(&before, tracker_stats(&f.tracker));
    let (key, at_ns) = (m.addr, m.toa_ns);
    if effect.stepped {
        let back = effect.stepped_back;
        push(f, TrackChange::ClockStepped { back });
    }
    if effect.moved {
        push(f, TrackChange::Moved { key, at_ns });
    } else if effect.began {
        note_began(f, key, at_ns);
    }
    let adsb = matches!(source, Some(AppliedSource::Adsb(_)));
    if let (true, Some(source)) = (effect.applied, source) {
        push(
            f,
            TrackChange::Applied(AppliedReport {
                key: m.addr,
                source,
                at_ns: m.toa_ns,
                lat_e7: m.lat_e7,
                lon_e7: m.lon_e7,
                low_quality: m.flags & M_LOW_QUALITY != 0,
                altitude: ReportedAltitude::of(m),
            }),
        );
    } else if adsb && effect.taken {
        let mut altitude = ReportedAltitude::of(m);
        if effect.altitude_refused {
            altitude.alt_ft = NONE_I32;
        }
        push(
            f,
            TrackChange::Taken {
                key,
                at_ns,
                altitude,
            },
        );
    } else if !adsb
        && effect.taken
        && !effect.altitude_refused
        && key < KEY_RADAR_BASE
        && ReportedAltitude::of(m).alt_ft != NONE_I32
    {
        push(f, TrackChange::Plotted { key, at_ns });
    }
}

/// The key `key` has a filter it did not have: a new one, or one taken over from another key.
pub(super) fn note_began(f: &mut Fusion, key: u32, at_ns: i64) {
    push(f, TrackChange::Began { key, at_ns });
}

#[cfg(test)]
#[path = "applied_log_tests.rs"]
mod tests;
