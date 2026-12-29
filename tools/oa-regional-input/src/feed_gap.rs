//! Feed outage evidence for the recording importers (shell, B1). A feed that has no receipt group
//! for longer than [`MAX_FRAME_GAP_NS`] is recorded as `FEED <feed> DOWN` at the receipt of its
//! last data and `FEED <feed> UP` at the receipt where data resumes, so a recorder or feed outage
//! reaches the runtime as a state and not only as missing data (RULESET S1, S2).
//!
//! The gate sees receipt groups in order. It holds back the events from the last data of each live
//! feed onward (at most one threshold of receipts while one feed is silent, one group otherwise),
//! because the DOWN row belongs at the last data and the importer only learns of the outage later.

use std::collections::VecDeque;

use crate::input::{EventKind, Identity, NormalizedEvent, SourceKind};
use crate::limits::MAX_FRAME_GAP_NS;
use crate::recordings::EventProvenance;

/// `reason` of every `FEED` row the importers write. `input.rs` carries the reason as a free `u8`
/// (`EventKind::FeedState`) with no named codes, and the runtime does not read it; the existing
/// tests use 0 and 1, so 2 is the importer's: "no receipt group for longer than the gap limit".
pub const FEED_REASON_RECORDING_GAP: u8 = 2;

/// `emitted_item_ordinal` of the provenance of a `FEED` row the importer wrote itself. The row
/// copies the provenance of the neighbouring source event and carries this ordinal, which no
/// decoded item can reach.
pub const FEED_SYNTHESIZED_ORDINAL: u32 = u32::MAX;

/// Most events held while a feed is silent; far above one threshold of the densest feed.
const MAX_HELD_EVENTS: usize = 4 * 1024 * 1024;

/// The two sources an importer feeds: surveillance (ADS-B) and flight data (SFDPS).
pub(crate) fn feed_slot(source: SourceKind) -> Option<usize> {
    match source {
        SourceKind::Surveillance => Some(0),
        SourceKind::Flight => Some(1),
        SourceKind::Route | SourceKind::Weather | SourceKind::Adaptation => None,
    }
}

/// The feed an event is a sign of life of. A meter row is none: the metering publication is
/// another feed, and it must not hide an outage of the flight data.
fn heard_slot(event: &NormalizedEvent) -> Option<usize> {
    feed_slot(event.source).filter(|_| !matches!(event.kind, EventKind::Meter(_)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeedClock {
    Unseen,
    /// Receipt of the feed's latest data.
    Up(i64),
    Down,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GateError<E> {
    Emit(E),
    Allocation,
    Capacity,
    Invariant,
}

type Held = (NormalizedEvent, EventProvenance, bool);

pub(crate) struct FeedGate {
    clocks: [FeedClock; 2],
    held: VecDeque<Held>,
    centre: [u8; 4],
    outages: [u64; 2],
    synthesized: u64,
}

fn feed_row(template: &NormalizedEvent, available: bool, centre: [u8; 4]) -> NormalizedEvent {
    NormalizedEvent {
        input_receipt_ns: template.receipt_ns,
        receipt_ns: template.receipt_ns,
        source_ns: template.source_ns.min(template.receipt_ns),
        sequence: 0,
        source_message_id: None,
        source: template.source,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0,
        },
        centre,
        kind: EventKind::FeedState {
            available,
            reason: FEED_REASON_RECORDING_GAP,
        },
    }
}

fn feed_provenance(template: &EventProvenance) -> EventProvenance {
    EventProvenance {
        emitted_item_ordinal: FEED_SYNTHESIZED_ORDINAL,
        ..*template
    }
}

impl FeedGate {
    pub(crate) fn new(centre: [u8; 4]) -> Self {
        Self {
            clocks: [FeedClock::Unseen; 2],
            held: VecDeque::new(),
            centre,
            outages: [0; 2],
            synthesized: 0,
        }
    }

    /// `FEED` rows written so far: a DOWN for every outage and an UP for every outage whose feed
    /// has come back. An outage still open at the end of the data has no UP.
    pub(crate) fn synthesized(&self) -> u64 {
        self.synthesized
    }

    /// Outages found so far, by feed slot (surveillance, flight).
    pub(crate) fn outages(&self) -> [u64; 2] {
        self.outages
    }

    fn reserve_one<E>(&mut self) -> Result<(), GateError<E>> {
        if self.held.len() >= MAX_HELD_EVENTS {
            return Err(GateError::Capacity);
        }
        self.held.try_reserve(1).map_err(|_| GateError::Allocation)
    }

    /// Writes the DOWN row after the feed's last held event when the feed is silent past the limit.
    fn close_silent_feed<E>(&mut self, slot: usize, receipt_ns: i64) -> Result<(), GateError<E>> {
        let Some(&FeedClock::Up(last)) = self.clocks.get(slot) else {
            return Ok(());
        };
        let gap = receipt_ns.checked_sub(last).ok_or(GateError::Invariant)?;
        if gap <= MAX_FRAME_GAP_NS {
            return Ok(());
        }
        let at = self
            .held
            .iter()
            .rposition(|(event, _, synthetic)| !synthetic && heard_slot(event) == Some(slot))
            .ok_or(GateError::Invariant)?;
        let (template, origin) = self
            .held
            .get(at)
            .map(|(event, origin, _)| (*event, *origin))
            .ok_or(GateError::Invariant)?;
        self.reserve_one()?;
        self.held.insert(
            at + 1,
            (
                feed_row(&template, false, self.centre),
                feed_provenance(&origin),
                true,
            ),
        );
        *self.clocks.get_mut(slot).ok_or(GateError::Invariant)? = FeedClock::Down;
        self.synthesized = self.synthesized.saturating_add(1);
        let count = self.outages.get_mut(slot).ok_or(GateError::Invariant)?;
        *count = count.saturating_add(1);
        Ok(())
    }

    /// Accepts one receipt group in `(source, sequence)` order. Events that can no longer be
    /// preceded by a DOWN row are passed to `emit` as `(event, provenance, synthesized)`.
    pub(crate) fn push_group<E>(
        &mut self,
        group: &mut Vec<(NormalizedEvent, EventProvenance)>,
        emit: &mut impl FnMut(NormalizedEvent, EventProvenance, bool) -> Result<(), E>,
    ) -> Result<(), GateError<E>> {
        let Some(receipt_ns) = group.first().map(|(event, _)| event.receipt_ns) else {
            return Ok(());
        };
        let mut ups: [Option<(usize, Held)>; 2] = [None, None];
        for slot in 0..2usize {
            self.close_silent_feed(slot, receipt_ns)?;
            let first = group
                .iter()
                .position(|(event, _)| heard_slot(event) == Some(slot));
            let Some(first) = first else {
                continue;
            };
            let clock = self.clocks.get_mut(slot).ok_or(GateError::Invariant)?;
            if *clock == FeedClock::Down {
                let (template, origin) = group.get(first).ok_or(GateError::Invariant)?;
                let up = (
                    feed_row(template, true, self.centre),
                    feed_provenance(origin),
                    true,
                );
                *ups.get_mut(slot).ok_or(GateError::Invariant)? = Some((first, up));
            }
            *clock = FeedClock::Up(receipt_ns);
        }
        self.held
            .try_reserve(group.len().saturating_add(2))
            .map_err(|_| GateError::Allocation)?;
        if self.held.len().saturating_add(group.len()) > MAX_HELD_EVENTS {
            return Err(GateError::Capacity);
        }
        for (index, (event, origin)) in group.drain(..).enumerate() {
            for up in ups.iter_mut() {
                if up.as_ref().is_some_and(|(at, _)| *at == index) {
                    if let Some((_, row)) = up.take() {
                        self.held.push_back(row);
                        self.synthesized = self.synthesized.saturating_add(1);
                    }
                }
            }
            self.held.push_back((event, origin, false));
        }
        self.release(emit)
    }

    /// Releases every held event: nothing more can arrive to follow them.
    pub(crate) fn finish<E>(
        &mut self,
        emit: &mut impl FnMut(NormalizedEvent, EventProvenance, bool) -> Result<(), E>,
    ) -> Result<(), GateError<E>> {
        while let Some((event, origin, synthetic)) = self.held.pop_front() {
            emit(event, origin, synthetic).map_err(GateError::Emit)?;
        }
        Ok(())
    }

    /// Events before the oldest live feed's last data are final; the last data itself stays so a
    /// DOWN row can follow it.
    fn release<E>(
        &mut self,
        emit: &mut impl FnMut(NormalizedEvent, EventProvenance, bool) -> Result<(), E>,
    ) -> Result<(), GateError<E>> {
        let floor = self
            .clocks
            .iter()
            .filter_map(|clock| match clock {
                FeedClock::Up(last) => Some(*last),
                FeedClock::Unseen | FeedClock::Down => None,
            })
            .min();
        while self
            .held
            .front()
            .is_some_and(|(event, _, _)| floor.is_none_or(|floor| event.receipt_ns < floor))
        {
            let Some((event, origin, synthetic)) = self.held.pop_front() else {
                break;
            };
            emit(event, origin, synthetic).map_err(GateError::Emit)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::recordings_reader::RecordingSource;

    const CENTRE: [u8; 4] = *b"ZAU\0";

    fn event(source: SourceKind, receipt_ns: i64, sequence: u64) -> NormalizedEvent {
        NormalizedEvent {
            input_receipt_ns: receipt_ns,
            receipt_ns,
            source_ns: receipt_ns,
            sequence,
            source_message_id: None,
            source,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: 0xABCDEF,
            },
            centre: CENTRE,
            kind: EventKind::Ground,
        }
    }

    fn origin() -> EventProvenance {
        EventProvenance {
            source: RecordingSource::Adsb,
            stream_index: 0,
            frame_sequence: 1,
            input_receipt_ns: 0,
            jms_timestamp_ms: 0,
            mono_ns: None,
            oaf_flags: 0,
            frame_byte_offset: 0,
            skipped_before: 0,
            emitted_item_ordinal: 0,
            native_flags: 0,
            native_source: [0, 0],
        }
    }

    /// Runs `groups` (`(source, receipt)` pairs, one group each) through a gate and returns what
    /// it releases as `(source, receipt, label)`, label `U`/`D` for a synthesized UP/DOWN and
    /// `.` for a source event, plus the outage counts.
    fn run(groups: &[(SourceKind, i64)]) -> (Vec<(SourceKind, i64, char)>, [u64; 2]) {
        let mut gate = FeedGate::new(CENTRE);
        let mut out = Vec::new();
        let mut emit = |event: NormalizedEvent, _: EventProvenance, synthetic: bool| {
            let label = match (synthetic, event.kind) {
                (
                    true,
                    EventKind::FeedState {
                        available: true, ..
                    },
                ) => 'U',
                (true, EventKind::FeedState { .. }) => 'D',
                _ => '.',
            };
            out.push((event.source, event.receipt_ns, label));
            Ok::<(), ()>(())
        };
        for (index, (source, receipt)) in groups.iter().enumerate() {
            let mut group = vec![(event(*source, *receipt, index as u64), origin())];
            gate.push_group(&mut group, &mut emit).unwrap();
        }
        gate.finish(&mut emit).unwrap();
        (out, gate.outages())
    }

    const S: SourceKind = SourceKind::Surveillance;
    const F: SourceKind = SourceKind::Flight;

    // Derivation: one surveillance feed with data at 10 s then at 10 s + gap. A gap equal to the
    // 60 s limit is not an outage (the limit is inclusive, as at the runtime frame gap); one
    // nanosecond more is, and then DOWN sits at the last data (10 s) and UP at the resumed data.
    // REQ: OA-REG-035
    #[test]
    fn an_outage_is_down_then_up_at_the_exact_times_with_one_step_either_side() {
        let first = 10_000_000_000i64;
        for (gap, outage) in [
            (MAX_FRAME_GAP_NS - 1, false),
            (MAX_FRAME_GAP_NS, false),
            (MAX_FRAME_GAP_NS + 1, true),
        ] {
            let (rows, outages) = run(&[(S, first), (S, first + gap)]);
            if outage {
                assert_eq!(
                    rows,
                    vec![
                        (S, first, '.'),
                        (S, first, 'D'),
                        (S, first + gap, 'U'),
                        (S, first + gap, '.'),
                    ],
                    "gap {gap}"
                );
                assert_eq!(outages, [1, 0]);
            } else {
                assert_eq!(
                    rows,
                    vec![(S, first, '.'), (S, first + gap, '.')],
                    "gap {gap}"
                );
                assert_eq!(outages, [0, 0]);
            }
        }
    }

    // Derivation: surveillance has data at 0 s and 1 s and then resumes at 100 s; flight data
    // runs every 30 s throughout, so only the surveillance feed is silent (99 s > 60 s). The DOWN
    // row goes after the 1 s surveillance event, ahead of the flight events at 30 s and 60 s that
    // were already received, and the flight feed has no outage.
    // REQ: OA-REG-035
    #[test]
    fn one_silent_feed_is_marked_while_the_other_feed_keeps_flowing() {
        let s = 1_000_000_000i64;
        let (rows, outages) = run(&[
            (S, 0),
            (S, s),
            (F, 30 * s),
            (F, 60 * s),
            (S, 100 * s),
            (F, 100 * s),
        ]);
        assert_eq!(
            rows,
            vec![
                (S, 0, '.'),
                (S, s, '.'),
                (S, s, 'D'),
                (F, 30 * s, '.'),
                (F, 60 * s, '.'),
                (S, 100 * s, 'U'),
                (S, 100 * s, '.'),
                (F, 100 * s, '.'),
            ]
        );
        assert_eq!(outages, [1, 0]);
    }

    // Derivation: flight data at 0 s and 100 s with a meter row at 30 s and at 70 s: the flight
    // feed was silent 100 s, past the limit, though no 60 s went without a flight-source row.
    // REQ: OA-REG-035
    #[test]
    fn a_meter_row_does_not_hide_an_outage_of_the_flight_data() {
        let line = "v1\t1\t1\t0\tFLIGHT\t0\t000000\tZAU\tMETER\tZAU\tSET\t-\tTST123\t-\t-\tFIXAA\t\
                    -\t5000\t-\t-";
        let meter = crate::input::parse_event_line(line).unwrap().kind;
        let mut gate = FeedGate::new(CENTRE);
        let mut rows = Vec::new();
        let mut emit = |event: NormalizedEvent, _: EventProvenance, _: bool| {
            rows.push((event.receipt_ns / 1_000_000_000, event.kind));
            Ok::<(), ()>(())
        };
        for (at_s, kind) in [
            (0, EventKind::Ground),
            (30, meter),
            (70, meter),
            (100, EventKind::Ground),
        ] {
            let mut one = event(SourceKind::Flight, at_s * 1_000_000_000, 0);
            one.kind = kind;
            gate.push_group(&mut vec![(one, origin())], &mut emit)
                .unwrap();
        }
        gate.finish(&mut emit).unwrap();
        assert_eq!(gate.outages(), [0, 1]);
        let marks: Vec<(i64, bool)> = rows
            .iter()
            .filter_map(|(at, kind)| match kind {
                EventKind::FeedState { available, .. } => Some((*at, *available)),
                _ => None,
            })
            .collect();
        assert_eq!(marks, vec![(0, false), (100, true)]);
    }

    // Derivation: the surveillance outage is reported once; a second long silence after the
    // feed came back is a second outage, and a feed that never had data has none.
    // REQ: OA-REG-035
    #[test]
    fn each_outage_is_marked_once_and_a_feed_never_seen_has_none() {
        let s = 1_000_000_000i64;
        let (rows, outages) = run(&[(S, 0), (S, 100 * s), (S, 101 * s), (S, 200 * s)]);
        let marks: Vec<(i64, char)> = rows
            .iter()
            .filter(|(_, _, label)| *label != '.')
            .map(|(_, receipt, label)| (*receipt, *label))
            .collect();
        assert_eq!(
            marks,
            vec![(0, 'D'), (100 * s, 'U'), (101 * s, 'D'), (200 * s, 'U')]
        );
        assert_eq!(outages, [2, 0]);
    }
}
