//! The presentation as bytes (OA-REG-154). [`presentation_state_encode`] writes what decides the
//! next frames: when each alert began, what is sounding, the reports expected, the entries waiting
//! and the last frame's own bytes, from which the frame is read back. The frame is state because a
//! redraw (`refresh_presentation`), a controls draw and a display's report read it between two
//! cutoffs. [`presentation_state_decode`] reads it into a presentation made for the runtime's own
//! profile. Every type is taken apart with no `..`, so a new field does not compile until it is
//! written here or named as not written. Bytes that do not fit are refused by field name.
//!
//! The frame, the alert starts and the sounds grow past the room first reserved for them as a
//! session gets busy. Both sides hold them to the same bounds, so what is written is read; over a
//! bound the writer refuses, while the session still runs.

use super::{Presentation, DISPLAY_SEQ_ROOM, ENTRY_ROOM, START_ROOM};
use crate::runtime::RegionalRuntime;
use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipLine, OwnershipPhase};
use oa_display_interface as dif;
use oa_field_codec::{CodecError, Dec, Enc};

/// The most alerts a frame that can be sent to a display holds, each at least 43 bytes of it: the
/// bound of the alert starts and of the sounds, which are one an alert.
const ALERTS_MOST: usize = dif::MAX_FRAME_BYTES / 43;

fn refuse_unless(holds: bool, field: &'static str) -> Result<(), CodecError> {
    if holds {
        Ok(())
    } else {
        Err(CodecError::BadValue(field))
    }
}

/// Alerts of the nets that keep no start time of their own, remembered from frame to frame so
/// that an alert's start is the engine time of the first update that published it. Two sorted
/// tables, reserved once; the one for the frame being made is sorted when the frame is done.
pub(super) struct StartBook {
    pub(super) old: Vec<(u8, u32, u32, u32, i64)>,
    pub(super) new: Vec<(u8, u32, u32, u32, i64)>,
}

impl StartBook {
    pub(super) fn new() -> Self {
        Self {
            old: Vec::with_capacity(START_ROOM),
            new: Vec::with_capacity(START_ROOM),
        }
    }

    pub(super) fn begin(&mut self) {
        self.new.clear();
    }

    pub(super) fn start(&mut self, net: u8, a: u32, b: u32, c: u32, now_ns: i64) -> i64 {
        let at = self
            .old
            .binary_search_by(|e| (e.0, e.1, e.2, e.3).cmp(&(net, a, b, c)));
        let ns = at
            .ok()
            .and_then(|at| self.old.get(at))
            .map_or(now_ns, |e| e.4);
        self.new.push((net, a, b, c, ns));
        ns
    }

    pub(super) fn finish(&mut self) {
        self.new.sort_unstable();
        std::mem::swap(&mut self.old, &mut self.new);
    }
}

/// The first of what `p` holds that no reader would take, by name.
fn over_bound(p: &Presentation) -> Option<&'static str> {
    [
        ("frame", p.bytes.len() > dif::MAX_FRAME_BYTES),
        ("alert starts", p.starts.old.len() > ALERTS_MOST),
        ("sounds", p.aural.sounding() > ALERTS_MOST),
        ("waiting entries", p.console_entries.len() > ENTRY_ROOM),
        ("carried answers", p.carried.over_bound()),
    ]
    .into_iter()
    .find_map(|(name, over)| over.then_some(name))
}

/// Appends the presentation's state. Before the first frame there is none, which is said. `Err`
/// names what has grown over its bound, and then nothing is appended.
pub(crate) fn presentation_state_encode(
    runtime: &RegionalRuntime,
    enc: &mut Enc,
) -> Result<(), &'static str> {
    if let Some(name) = runtime.presentation.as_deref().and_then(over_bound) {
        return Err(name);
    }
    // The surveillance's `published` is not written: each update fills it (`prepare_published`)
    // before its frame is assembled from it, and no redraw or report reads it.
    enc.bool(runtime.surveillance.frame_unshown);
    enc.bool(runtime.presentation.is_some());
    if let Some(p) = runtime.presentation.as_deref() {
        encode(p, enc);
    }
    Ok(())
}

/// Reads what [`presentation_state_encode`] wrote into `runtime`, which was made for the profile it
/// was written under. A refusal leaves the runtime as it was.
pub(crate) fn presentation_state_decode(
    runtime: &mut RegionalRuntime,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let unshown = dec.bool()?;
    let present = dec.bool()?;
    let before = runtime.presentation.take();
    if present {
        runtime.presentation_mut();
        let read = match runtime.presentation.as_deref_mut() {
            Some(p) => decode(p, dec),
            None => Err(CodecError::BadValue("presentation")),
        };
        if let Err(refused) = read {
            runtime.presentation = before;
            return Err(refused);
        }
    }
    runtime.surveillance.frame_unshown = unshown;
    Ok(())
}

fn encode(p: &Presentation, enc: &mut Enc) {
    let Presentation {
        // Read back from `bytes`, and its digest with it.
        frame: _,
        bytes,
        digest: _,
        // `Presentation::new` fills these three from the build, the adaptation the runtime was
        // given and the message table; the caller of a state compares the digests.
        build_id: _,
        adaptation: _,
        messages: _,
        // Scratch of one frame. `scene_marks_into` in `scope_alerts_before_other_nets` fills
        // `marks`; `surveillance_ca_pairs_into` empties and fills `pairs`, and
        // `surveillance_track_codes` `codes`; `tracks` empties and fills `clamped`;
        // `surveillance_terrain_rows` fills `terrain`; `emergency_alerts` empties `emergencies`
        // before it fills it: each before the same frame reads it.
        marks: _,
        pairs: _,
        codes: _,
        clamped: _,
        terrain: _,
        emergencies: _,
        starts,
        aural,
        last_entry,
        console_entries,
        said,
        carried,
        display_seqs,
        display_seq_at,
        clipped_texts,
        published_ownership,
        published_sua,
        monitor,
        noted,
        // Scratch: `AlertPositions::mark_for` empties its table before it reads it.
        positions: _,
        // Scratch: `decode_report_into` or `build_report` fills `report`, and `display_report`
        // empties `report_bytes`, before either is read.
        report: _,
        report_bytes: _,
        report_seq,
    } = p;
    enc.usize(bytes.len());
    enc.raw(bytes);
    starts_encode(starts, enc);
    aural.state_encode(enc);
    let (seq, state) = last_entry.unwrap_or_default();
    enc.bool(last_entry.is_some());
    enc.u64(seq);
    enc.u8(state);
    enc.usize(console_entries.len());
    for entry in console_entries {
        entry_encode(entry, enc);
    }
    said.state_encode(enc);
    carried.state_encode(enc);
    for (ordinal, display_seq) in display_seqs {
        enc.u64(*ordinal);
        enc.u64(*display_seq);
    }
    enc.usize(*display_seq_at);
    enc.u64(*clipped_texts);
    ownership_encode(*published_ownership, enc);
    enc.u64(*published_sua);
    monitor.state_encode(enc);
    enc.raw(noted);
    enc.u64(*report_seq);
}

/// Reads into a presentation just made, so what is not written is as a new one has it.
fn decode(p: &mut Presentation, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let len = dec.usize()?;
    refuse_unless(len <= dif::MAX_FRAME_BYTES, "frame")?;
    p.bytes.clear();
    p.bytes.extend_from_slice(dec.rest(len)?);
    // No bytes is no frame yet: the frame and its digest stay empty.
    if len != 0 {
        p.digest = dif::decode_into(&p.bytes, &mut p.frame)
            .map_err(|_| CodecError::BadValue("frame"))?
            .digest;
    }
    starts_decode(&mut p.starts, dec)?;
    p.aural.state_decode(ALERTS_MOST, dec)?;
    let held = dec.bool()?;
    let last = (dec.u64()?, dec.u8()?);
    p.last_entry = held.then_some(last);
    let entries = dec.usize()?;
    refuse_unless(entries <= ENTRY_ROOM, "console_entries.len")?;
    p.console_entries.clear();
    for _ in 0..entries {
        p.console_entries.push(entry_decode(dec)?);
    }
    p.said.state_decode(dec)?;
    p.carried.state_decode(dec)?;
    for slot in &mut p.display_seqs {
        *slot = (dec.u64()?, dec.u64()?);
    }
    p.display_seq_at = dec.usize()?;
    refuse_unless(p.display_seq_at < DISPLAY_SEQ_ROOM, "display_seq_at")?;
    p.clipped_texts = dec.u64()?;
    p.published_ownership = ownership_decode(dec)?;
    p.published_sua = dec.u64()?;
    p.monitor.state_decode(dec)?;
    p.noted = dec.arr()?;
    p.report_seq = dec.u64()?;
    Ok(())
}

/// The starts of the last frame's alerts, sorted. `new` is emptied by `StartBook::begin`.
fn starts_encode(starts: &StartBook, enc: &mut Enc) {
    let StartBook { old, new: _ } = starts;
    enc.usize(old.len());
    for &(net, a, b, c, ns) in old {
        enc.u8(net);
        enc.u32(a);
        enc.u32(b);
        enc.u32(c);
        enc.i64(ns);
    }
}

fn starts_decode(starts: &mut StartBook, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let len = dec.usize()?;
    refuse_unless(len <= ALERTS_MOST, "starts.len")?;
    starts.old.clear();
    starts.old.reserve(len);
    for _ in 0..len {
        let row = (dec.u8()?, dec.u32()?, dec.u32()?, dec.u32()?, dec.i64()?);
        // `StartBook::start` searches it.
        refuse_unless(
            starts.old.last().is_none_or(|last| *last <= row),
            "starts.order",
        )?;
        starts.old.push(row);
    }
    Ok(())
}

pub(super) fn entry_encode(entry: &dif::EntryResult, enc: &mut Enc) {
    let dif::EntryResult {
        entry_seq,
        channel,
        state,
        next_step,
        msg,
        text,
    } = entry;
    enc.u64(*entry_seq);
    enc.u8(*channel);
    enc.u8(*state);
    enc.u8(*next_step);
    enc.u16(*msg);
    // A text is at most `TEXT_MAX` bytes, which a byte counts.
    enc.u8(u8::try_from(text.len()).unwrap_or(u8::MAX));
    enc.raw(text.as_bytes());
}

pub(super) fn entry_decode(dec: &mut Dec<'_>) -> Result<dif::EntryResult, CodecError> {
    Ok(dif::EntryResult {
        entry_seq: dec.u64()?,
        channel: dec.u8()?,
        state: dec.u8()?,
        next_step: dec.u8()?,
        msg: dec.u16()?,
        text: {
            let len = usize::from(dec.u8()?);
            dif::Text::from_wire(dec.rest(len)?)
                .ok_or(CodecError::BadValue("console_entries.text"))?
        },
    })
}

fn ownership_encode(line: Option<OwnershipLine>, enc: &mut Enc) {
    match line {
        None => enc.u8(0),
        Some(OwnershipLine::Flight {
            callsign,
            owner,
            handoff,
        }) => {
            enc.u8(1);
            enc.raw(&callsign);
            match owner {
                OwnerField::Stated(unit) => {
                    enc.u8(0);
                    enc.raw(&unit);
                }
                OwnerField::Doubtful(None) => enc.u8(1),
                OwnerField::Doubtful(Some(unit)) => {
                    enc.u8(2);
                    enc.raw(&unit);
                }
                OwnerField::Unstated => enc.u8(3),
            }
            match handoff {
                HandoffField::Phase(OwnershipPhase::Current) => enc.u8(0),
                HandoffField::Phase(OwnershipPhase::Offered { to }) => {
                    enc.u8(1);
                    enc.raw(&to);
                }
                HandoffField::Phase(OwnershipPhase::Accepted { by }) => {
                    enc.u8(2);
                    enc.raw(&by);
                }
                HandoffField::Phase(OwnershipPhase::StaleOffer { to }) => {
                    enc.u8(3);
                    enc.raw(&to);
                }
                HandoffField::Doubtful => enc.u8(4),
            }
        }
        Some(OwnershipLine::NotInView { callsign }) => {
            enc.u8(2);
            enc.raw(&callsign);
        }
    }
}

fn ownership_decode(dec: &mut Dec<'_>) -> Result<Option<OwnershipLine>, CodecError> {
    let unknown = |tag| CodecError::UnknownTag("published_ownership", tag);
    Ok(match dec.u8()? {
        0 => None,
        1 => {
            let callsign = dec.arr()?;
            let owner = match dec.u8()? {
                0 => OwnerField::Stated(dec.arr()?),
                1 => OwnerField::Doubtful(None),
                2 => OwnerField::Doubtful(Some(dec.arr()?)),
                3 => OwnerField::Unstated,
                tag => return Err(unknown(tag)),
            };
            let handoff = match dec.u8()? {
                0 => HandoffField::Phase(OwnershipPhase::Current),
                1 => HandoffField::Phase(OwnershipPhase::Offered { to: dec.arr()? }),
                2 => HandoffField::Phase(OwnershipPhase::Accepted { by: dec.arr()? }),
                3 => HandoffField::Phase(OwnershipPhase::StaleOffer { to: dec.arr()? }),
                4 => HandoffField::Doubtful,
                tag => return Err(unknown(tag)),
            };
            Some(OwnershipLine::Flight {
                callsign,
                owner,
                handoff,
            })
        }
        2 => Some(OwnershipLine::NotInView {
            callsign: dec.arr()?,
        }),
        tag => return Err(unknown(tag)),
    })
}

#[cfg(test)]
#[path = "presentation_state_tests.rs"]
pub(crate) mod tests;
