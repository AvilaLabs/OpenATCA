//! The encoder: a [`PresentationFrame`] to the bytes of the specification.

use crate::frame::{
    section_required, PresentationFrame, ScopeTarget, TrackRecord, TrailPoint,
    INTERFACE_MINOR_AURAL, INTERFACE_MINOR_EMERGENCIES, SECTION_ALERTS, SECTION_AURAL,
    SECTION_EMERGENCIES, SECTION_ENTRIES, SECTION_FACTS, SECTION_FLIGHTS, SECTION_INHIBITS,
    SECTION_LISTS, SECTION_OVERLAYS, SECTION_ROUTES, SECTION_STATUS, SECTION_TRACKS,
};
use crate::text::Text;
use crate::wire::{DIGEST_AT, HEADER_LEN, MAGIC};
use alloc::vec::Vec;
use oa_sha256::core::sha256::Sha256;

/// Why a frame was not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// The encoding would not fit the 32-bit length of the header or of a section.
    FrameTooLarge,
}

impl EncodeError {
    /// The reason as a name.
    pub const fn reason(self) -> &'static str {
        match self {
            EncodeError::FrameTooLarge => "frame_too_large",
        }
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_text(out: &mut Vec<u8>, text: &Text) {
    // A text is at most 192 bytes, so its length is one byte.
    out.push(u8::try_from(text.len()).unwrap_or(u8::MAX));
    out.extend_from_slice(text.as_bytes());
}

/// Overwrites the four bytes at `at` with `v`; `at` was written by this encoder, so it is in range.
fn patch(out: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(slot) = out.get_mut(at..at + bytes.len()) {
        slot.copy_from_slice(bytes);
    }
}

/// One record: a length prefix, then what `fields` writes.
fn record(out: &mut Vec<u8>, fields: impl FnOnce(&mut Vec<u8>)) -> Result<(), EncodeError> {
    let at = out.len();
    put_u16(out, 0);
    fields(out);
    let len = out.len() - at - 2;
    let len = u16::try_from(len).map_err(|_| EncodeError::FrameTooLarge)?;
    patch(out, at, &len.to_le_bytes());
    Ok(())
}

/// One section: its header, a count, and what `records` writes.
fn section(
    out: &mut Vec<u8>,
    tag: u16,
    count: usize,
    records: impl FnOnce(&mut Vec<u8>) -> Result<(), EncodeError>,
) -> Result<(), EncodeError> {
    let at = out.len();
    put_u16(out, tag);
    put_u16(out, u16::from(section_required(tag)));
    put_u32(out, 0);
    put_u32(
        out,
        u32::try_from(count).map_err(|_| EncodeError::FrameTooLarge)?,
    );
    records(out)?;
    let body = out.len() - at - 8;
    let body = u32::try_from(body).map_err(|_| EncodeError::FrameTooLarge)?;
    patch(out, at + 4, &body.to_le_bytes());
    Ok(())
}

/// The digest of an encoded frame: SHA-256 of its bytes with the 32 bytes of the digest field
/// taken as zero. `None` when `bytes` is shorter than a header.
pub fn frame_digest(bytes: &[u8]) -> Option<[u8; 32]> {
    let head = bytes.get(..DIGEST_AT)?;
    let tail = bytes.get(HEADER_LEN..)?;
    let mut hash = Sha256::new();
    // The length of a frame is far under the hasher's limit, so none of these can fail.
    let _ = hash.update(head);
    let _ = hash.update(&[0u8; 32]);
    let _ = hash.update(tail);
    Some(hash.finalize())
}

/// A track record's fields, its scope columns when it has them, and its trail.
fn put_track(out: &mut Vec<u8>, t: &TrackRecord, trail_points: &[TrailPoint]) {
    put_u32(out, t.key);
    out.push(t.key_kind);
    put_i32(out, t.lat_e7);
    put_i32(out, t.lon_e7);
    put_i32(out, t.altitude_ft);
    out.push(t.altitude_kind);
    put_i32(out, t.east_mmps);
    put_i32(out, t.north_mmps);
    put_i32(out, t.vertical_rate_fpm);
    out.extend_from_slice(&t.callsign);
    put_u16(out, t.beacon_code);
    out.push(t.beacon_state);
    out.push(t.source_mix);
    put_u32(out, t.doubt);
    put_u32(out, t.r95_mm);
    put_u32(out, t.meas_age_ms);
    if let Some(s) = &t.scope {
        put_scope(out, s, trail_points);
    }
}

/// A track's scope columns and its trail positions, which are in the frame's pool.
fn put_scope(out: &mut Vec<u8>, s: &ScopeTarget, trail_points: &[TrailPoint]) {
    put_i32(out, s.alt_ft);
    put_u32(out, s.ident_age_s);
    put_u32(out, s.r95_m_bits);
    out.extend_from_slice(&s.callsign);
    put_u16(out, s.track_ddeg);
    put_u16(out, s.gs_dkt);
    put_u16(out, s.reacq_age_s);
    put_u16(out, s.ident);
    put_u16(out, s.flags);
    out.extend_from_slice(&s.vrate_fpm.to_le_bytes());
    out.push(s.ident_state);
    put_u16(out, s.meas_age_s);
    out.push(s.trail_len);
    out.push(s.detail);
    out.push(s.ground);
    out.push(s.claims);
    out.push(s.held);
    out.extend_from_slice(&s.flight_callsign);
    put_i32(out, s.assigned_ft);
    put_i32(out, s.interim_ft);
    out.extend_from_slice(&s.owner);
    out.push(s.ring);
    let first = usize::try_from(s.first_trail).unwrap_or(usize::MAX);
    let last = first.saturating_add(usize::from(s.trail_len));
    for p in trail_points.get(first..last).unwrap_or(&[]) {
        put_i32(out, p.lat_e7);
        put_i32(out, p.lon_e7);
    }
}

/// The aural section (11): one record for each sound due and each sound that stops.
fn put_aural_section(frame: &PresentationFrame, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    section(out, SECTION_AURAL, frame.aural.len(), |out| {
        frame.aural.iter().try_for_each(|e| {
            record(out, |out| {
                out.push(e.kind);
                out.push(e.net);
                put_u32(out, e.key_a);
                put_u32(out, e.key_b);
                put_u32(out, e.key_c);
                put_i64(out, e.alert_start_ns);
                out.push(e.grade);
                out.push(e.phase);
                out.push(e.stop_reason);
                put_i64(out, e.start_ns);
            })
        })
    })
}

/// The emergencies section (13): one record for each emergency marked and not ended.
fn put_emergency_section(frame: &PresentationFrame, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    section(out, SECTION_EMERGENCIES, frame.emergencies.len(), |out| {
        frame.emergencies.iter().try_for_each(|e| {
            record(out, |out| {
                put_u32(out, e.id);
                out.push(e.flags);
                put_u32(out, e.key);
                put_u32(out, e.alert_key);
                out.extend_from_slice(&e.gufi);
                out.extend_from_slice(&e.callsign);
                out.extend_from_slice(&e.marked_by);
                put_i64(out, e.marked_ns);
                put_i32(out, e.lat_e7);
                put_i32(out, e.lon_e7);
                put_i64(out, e.position_ns);
                put_i32(out, e.alt_ft);
                out.extend_from_slice(&e.was);
                put_i64(out, e.found_ns);
                out.push(e.possible);
                out.extend_from_slice(&e.to);
                out.extend_from_slice(&e.pass);
                out.push(e.more_passes);
                out.push(e.plans);
                for t in [&e.aircraft_type, &e.nature, &e.wishes] {
                    put_i64(out, t.at_ns);
                    out.extend_from_slice(&t.by);
                    put_text(out, &t.text);
                }
                for n in [&e.fuel_minutes, &e.persons] {
                    put_u32(out, n.value);
                    put_i64(out, n.at_ns);
                    out.extend_from_slice(&n.by);
                }
            })
        })
    })
}

/// The inhibit areas, the picture facts and the overlays, sections 8, 9 and 10.
fn put_picture_sections(frame: &PresentationFrame, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    section(out, SECTION_INHIBITS, frame.inhibits.len(), |out| {
        frame.inhibits.iter().try_for_each(|a| {
            record(out, |out| {
                out.push(a.net);
                put_i64(out, a.start_ns);
                put_i64(out, a.end_ns);
                let first = usize::try_from(a.first_vertex).unwrap_or(usize::MAX);
                let last = first.saturating_add(usize::from(a.vertex_count));
                let points = frame.inhibit_points.get(first..last).unwrap_or(&[]);
                // A record that names vertices the frame does not hold carries none.
                out.push(u8::try_from(points.len()).unwrap_or(0));
                for p in points {
                    put_i32(out, p.lat_e7);
                    put_i32(out, p.lon_e7);
                }
                put_text(out, &a.label);
            })
        })
    })?;
    let facts = frame.facts.iter();
    section(out, SECTION_FACTS, facts.len(), |out| {
        facts.into_iter().try_for_each(|f| {
            record(out, |out| {
                put_i64(out, f.newest_track_ns);
                put_i64(out, f.frozen_limit_ns);
                put_u32(out, f.flags);
                put_u32(out, f.terrain_refused_caution);
                put_u32(out, f.terrain_refused_warning);
            })
        })
    })?;
    section(out, SECTION_OVERLAYS, frame.overlays.len(), |out| {
        frame.overlays.iter().try_for_each(|o| {
            record(out, |out| {
                out.push(o.kind);
                out.push(o.state);
                put_i32(out, o.a);
                put_i32(out, o.b);
                put_i32(out, o.c);
                put_i32(out, o.d);
                put_u32(out, o.e);
                out.extend_from_slice(&o.id);
                out.extend_from_slice(&o.other);
                let first = usize::try_from(o.first_point).unwrap_or(usize::MAX);
                let last = first.saturating_add(usize::from(o.point_count));
                let points = frame.overlay_points.get(first..last).unwrap_or(&[]);
                // A record that names vertices the frame does not hold carries none.
                put_u16(out, u16::try_from(points.len()).unwrap_or(0));
                for p in points {
                    put_i32(out, p.lat_e7);
                    put_i32(out, p.lon_e7);
                }
                put_text(out, &o.text);
            })
        })
    })?;
    Ok(())
}

/// Encodes `frame` into `out` (emptied first). `out` is grown only when it is too small, so a
/// buffer reserved to [`crate::Capacity::max_encoded_len`] is never grown. Returns the frame's
/// digest, which is also written into the header.
pub fn encode(frame: &PresentationFrame, out: &mut Vec<u8>) -> Result<[u8; 32], EncodeError> {
    out.clear();
    let h = &frame.header;
    out.extend_from_slice(&MAGIC);
    put_u16(out, h.major);
    // A frame with aural events is minor 2 whatever the header says; one without is as it always was.
    let aural = !frame.aural.is_empty();
    let emergencies = !frame.emergencies.is_empty();
    let minor = if emergencies {
        INTERFACE_MINOR_EMERGENCIES
    } else if aural {
        INTERFACE_MINOR_AURAL
    } else {
        0
    };
    put_u16(out, h.minor.max(minor));
    put_u32(out, 0);
    put_u32(out, 10 + u32::from(aural) + u32::from(emergencies));
    put_u64(out, h.sequence);
    put_i64(out, h.engine_time_ns);
    out.extend_from_slice(&h.build_id);
    out.extend_from_slice(&h.adaptation);
    out.extend_from_slice(&[0u8; 32]);
    section(out, SECTION_TRACKS, frame.tracks.len(), |out| {
        frame
            .tracks
            .iter()
            .try_for_each(|t| record(out, |out| put_track(out, t, &frame.trail_points)))
    })?;
    section(out, SECTION_FLIGHTS, frame.flights.len(), |out| {
        frame.flights.iter().try_for_each(|f| {
            record(out, |out| {
                put_u32(out, f.key);
                out.extend_from_slice(&f.gufi);
                out.extend_from_slice(&f.callsign);
                out.push(f.join);
                out.push(f.plan_state);
                put_i32(out, f.assigned_ft);
                put_i32(out, f.interim_ft);
                out.extend_from_slice(&f.departure);
                out.extend_from_slice(&f.destination);
                out.extend_from_slice(&f.owner);
                out.push(f.handoff_state);
                out.extend_from_slice(&f.handoff_from);
                out.extend_from_slice(&f.handoff_to);
                out.extend_from_slice(&f.handoff_accepted_by);
                out.push(f.pointout);
                out.push(f.doubt);
            })
        })
    })?;
    section(out, SECTION_ALERTS, frame.alerts.len(), |out| {
        frame.alerts.iter().try_for_each(|a| {
            record(out, |out| {
                out.push(a.net);
                put_u32(out, a.key_a);
                put_u32(out, a.key_b);
                put_i64(out, a.start_ns);
                out.push(a.grade);
                out.push(a.ack);
                out.push(a.flags);
                put_u16(out, a.rank);
                put_u32(out, a.mark_a);
                put_u32(out, a.mark_b);
                put_i32(out, a.margin);
                put_u16(out, a.msg);
                put_u32(out, a.key_c);
                put_text(out, &a.text);
                out.push(a.doubt);
                out.push(a.tie);
                out.push(a.state);
            })
        })
    })?;
    section(out, SECTION_STATUS, frame.statuses.len(), |out| {
        frame.statuses.iter().try_for_each(|s| {
            record(out, |out| {
                put_u16(out, s.rank);
                out.push(s.kind);
                out.push(s.subject);
                out.push(s.flags);
                out.push(s.next_step);
                put_u16(out, s.msg);
                put_text(out, &s.text);
            })
        })
    })?;
    section(out, SECTION_LISTS, frame.lists.len(), |out| {
        frame.lists.iter().try_for_each(|l| {
            record(out, |out| {
                out.push(l.list);
                out.push(l.state);
                out.extend_from_slice(&l.ident);
                out.extend_from_slice(&l.other);
                put_i64(out, l.time_ns);
                put_i32(out, l.number);
                put_u16(out, l.msg);
                put_text(out, &l.text);
            })
        })
    })?;
    section(out, SECTION_ENTRIES, frame.entries.len(), |out| {
        frame.entries.iter().try_for_each(|e| {
            record(out, |out| {
                put_u64(out, e.entry_seq);
                out.push(e.channel);
                out.push(e.state);
                out.push(e.next_step);
                put_u16(out, e.msg);
                put_text(out, &e.text);
            })
        })
    })?;
    section(out, SECTION_ROUTES, frame.routes.len(), |out| {
        frame.routes.iter().try_for_each(|r| {
            record(out, |out| {
                put_u32(out, r.key);
                out.extend_from_slice(&r.gufi);
                out.push(r.eta_state);
                put_i64(out, r.eta_ns);
                out.extend_from_slice(&r.eta_fix);
                put_u16(out, r.total_points);
                let first = usize::try_from(r.first_point).unwrap_or(usize::MAX);
                let last = first.saturating_add(usize::from(r.point_count));
                let points = frame.route_points.get(first..last).unwrap_or(&[]);
                // A record that names points the frame does not hold carries none.
                put_u16(out, u16::try_from(points.len()).unwrap_or(0));
                for p in points {
                    put_i32(out, p.lat_e7);
                    put_i32(out, p.lon_e7);
                    out.extend_from_slice(&p.ident);
                }
            })
        })
    })?;
    put_picture_sections(frame, out)?;
    if aural {
        put_aural_section(frame, out)?;
    }
    if emergencies {
        put_emergency_section(frame, out)?;
    }
    let total = u32::try_from(out.len()).map_err(|_| EncodeError::FrameTooLarge)?;
    patch(out, 8, &total.to_le_bytes());
    let digest = frame_digest(out).ok_or(EncodeError::FrameTooLarge)?;
    patch(out, DIGEST_AT, &digest);
    Ok(digest)
}
