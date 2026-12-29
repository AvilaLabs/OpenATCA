//! What the engine publishes of the picture that no record carries: the outlines of the special
//! use areas and the interference areas, the wake cue and converging runway marks, the ownership
//! line, the sectors the position holds and the pieces of the strip's track-loss row (section 10 of
//! `docs/interface/PRESENTATION_FRAME.md`). Each is stated as the engine holds it; where it stands
//! on a display, and whether it fits, is the display's.
//!
//! Class: shell. A child of the surveillance module for its private tables.

use super::Surveillance;
use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipLine, OwnershipPhase};
use oa_display_interface as dif;

/// The overlay and vertex tables of a frame, and the count of texts cut to the wire.
// A7.2: cold struct, one per frame, borrows only.
pub(crate) struct OverlayOut<'a> {
    pub overlays: &'a mut Vec<dif::Overlay>,
    pub points: &'a mut Vec<dif::TrailPoint>,
    pub clipped: &'a mut u64,
}

/// What a coast track's position rests on.
const COAST_BASIS: &str = "FLAT ROUTE ESTIMATE";

/// One overlay before it is pushed: the fields a kind does not use stay at their defaults.
#[derive(Default)]
struct Piece<'a> {
    kind: u8,
    state: u8,
    abcd: [i32; 4],
    e: u32,
    id: [u8; 8],
    other: [u8; 8],
    vertices: &'a [(i32, i32)],
    text: &'a str,
}

impl OverlayOut<'_> {
    fn push(&mut self, piece: Piece<'_>) {
        let first_point = u32::try_from(self.points.len()).unwrap_or(u32::MAX);
        let kept = piece.vertices.len().min(dif::OVERLAY_POINTS_MAX);
        if kept < piece.vertices.len() {
            *self.clipped = self.clipped.saturating_add(1);
        }
        self.points.extend(
            piece
                .vertices
                .iter()
                .take(kept)
                .map(|&(lat_e7, lon_e7)| dif::TrailPoint { lat_e7, lon_e7 }),
        );
        let mut overlay = dif::Overlay {
            kind: piece.kind,
            state: piece.state,
            a: piece.abcd[0],
            b: piece.abcd[1],
            c: piece.abcd[2],
            d: piece.abcd[3],
            e: piece.e,
            id: piece.id,
            other: piece.other,
            first_point,
            point_count: u16::try_from(kept).unwrap_or(u16::MAX),
            text: dif::Text::EMPTY,
        };
        if overlay.text.set(piece.text) {
            *self.clipped = self.clipped.saturating_add(1);
        }
        self.overlays.push(overlay);
    }

    fn strip(&mut self, state: u8, text: &str, count: i32) {
        self.push(Piece {
            kind: dif::OVERLAY_STRIP,
            state,
            abcd: [count, 0, 0, 0],
            text,
            ..Piece::default()
        });
    }
}

/// The ownership line as the frame states it.
pub(crate) fn ownership_piece(out: &mut OverlayOut<'_>, kind: u8, line: &OwnershipLine) {
    let (callsign, owner, handoff) = match *line {
        OwnershipLine::Flight {
            callsign,
            owner,
            handoff,
        } => (callsign, Some(owner), Some(handoff)),
        OwnershipLine::NotInView { callsign } => (callsign, None, None),
    };
    let (owner_kind, owner_unit) = match owner {
        Some(OwnerField::Stated(unit)) => (0, unit),
        Some(OwnerField::Doubtful(Some(unit))) => (1, unit),
        Some(OwnerField::Doubtful(None)) => (2, [0; 8]),
        Some(OwnerField::Unstated) | None => (3, [0; 8]),
    };
    let (handoff_kind, handoff_unit) = match handoff {
        Some(HandoffField::Doubtful) | None => (0, [0u8; 8]),
        Some(HandoffField::Phase(OwnershipPhase::Current)) => (1, [0; 8]),
        Some(HandoffField::Phase(OwnershipPhase::Offered { to })) => (2, to),
        Some(HandoffField::Phase(OwnershipPhase::Accepted { by })) => (3, by),
        Some(HandoffField::Phase(OwnershipPhase::StaleOffer { to })) => (4, to),
    };
    let unit: String = handoff_unit
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| char::from(b))
        .collect();
    out.push(Piece {
        kind,
        state: u8::from(owner.is_none()),
        abcd: [owner_kind, handoff_kind, 0, 0],
        id: callsign,
        other: owner_unit,
        text: &unit,
        ..Piece::default()
    });
}

/// Publishes what the session holds of the picture into the overlays of a frame. A profile that
/// draws no scope publishes none of it.
pub(crate) fn publish_overlays(s: &Surveillance, out: &mut OverlayOut<'_>) {
    if !s.profile.render_scope {
        return;
    }
    if let Some(layer) = crate::surveillance::surveillance_weather_layer(s) {
        layer.append_overlays(out.overlays);
    }
    if let Some(set) = s.sua.as_deref() {
        for (at, ring) in set.active_rings().enumerate() {
            out.push(Piece {
                kind: dif::OVERLAY_SUA_RING,
                e: u32::try_from(at).unwrap_or(u32::MAX),
                vertices: ring,
                ..Piece::default()
            });
        }
    }
    if let Some(check) = s.adsb_check.as_deref() {
        for area in check.areas() {
            if let Some(corners) = area.corners() {
                out.push(Piece {
                    kind: dif::OVERLAY_INTERFERENCE,
                    state: area.kind as u8,
                    e: u32::from(area.aircraft),
                    vertices: &corners,
                    ..Piece::default()
                });
            }
        }
    }
    if let Some(wake) = s.wake.as_deref() {
        for cue in &wake.marks {
            out.push(Piece {
                kind: dif::OVERLAY_WAKE_CUE,
                state: (cue.state as u8) | if cue.predicted { 0x80 } else { 0 },
                abcd: [
                    cue.from_lat_e7,
                    cue.from_lon_e7,
                    cue.to_lat_e7,
                    cue.to_lon_e7,
                ],
                e: u32::from(cue.gap_tenths_nm) | (u32::from(cue.required_tenths_nm) << 16),
                ..Piece::default()
            });
        }
        if let Some(text) = &wake.status {
            out.strip(dif::STRIP_WAKE, text, 0);
        }
    }
    if let Some(crda) = s.crda.as_deref() {
        for &(lat_e7, lon_e7, address) in &crda.marks {
            out.push(Piece {
                kind: dif::OVERLAY_GHOST,
                abcd: [lat_e7, lon_e7, 0, 0],
                e: address,
                ..Piece::default()
            });
        }
        if let Some(text) = &crda.status {
            out.strip(dif::STRIP_CRDA, text, 0);
        }
    }
    // The coast tracks of flights not in surveillance (OA-TRK-457): an estimate along the route.
    for coast in s.control.coast_points() {
        out.push(Piece {
            kind: dif::OVERLAY_COAST_TRACK,
            state: u8::from(coast.at_route_end),
            abcd: [
                coast.lat_e7,
                coast.lon_e7,
                i32::try_from(coast.age_s).unwrap_or(i32::MAX),
                i32::try_from(coast.speed_kt).unwrap_or(i32::MAX),
            ],
            id: coast.callsign,
            text: COAST_BASIS,
            ..Piece::default()
        });
    }
    if let Some(line) = &s.ownership {
        ownership_piece(out, dif::OVERLAY_OWNERSHIP, line);
    }
    if let Some(held) = s.scope_sectors.as_deref() {
        out.push(Piece {
            kind: dif::OVERLAY_SECTORS_KNOWN,
            ..Piece::default()
        });
        for unit in held {
            out.push(Piece {
                kind: dif::OVERLAY_HELD_SECTOR,
                id: *unit,
                ..Piece::default()
            });
        }
    }
    for name in &s.notice_alt {
        out.strip(dif::STRIP_ALT_NAME, name, 0);
    }
    if let Some(route) = &s.notice_route {
        for name in &route.raised {
            out.strip(dif::STRIP_ROUTE_RAISED_NAME, name, 0);
        }
        for name in &route.changed {
            out.strip(dif::STRIP_ROUTE_CHANGED_NAME, name, 0);
        }
        if route.put_off > 0 {
            out.strip(
                dif::STRIP_ROUTE_PUT_OFF,
                "",
                i32::try_from(route.put_off).unwrap_or(i32::MAX),
            );
        }
    }
    if let Some(text) = &s.notice_hold {
        out.strip(dif::STRIP_HOLDS, text, 0);
    }
    if let Some(text) = &s.notice_codes {
        out.strip(dif::STRIP_NO_CODE, text, 0);
    }
    if let Some(now_ns) = s.previous_ns {
        let (suppressions, inhibits) =
            crate::alert_control::alert_control_counts(&s.inhibits, now_ns);
        let ended = s.ended_controls.count(now_ns);
        if let Some(text) = crate::alert_control::alert_controls_text(suppressions, inhibits, ended)
        {
            out.strip(dif::STRIP_CONTROLS, &text, 0);
        }
    }
}

/// Whether the session runs under rules that leave what was said of an emergency said (before 22).
pub(crate) fn set_told_once(s: &mut Surveillance, told_once: bool) {
    s.emergency_marks.set_told_once(told_once);
}

/// The config's positions by number, which name who states an emergency command.
pub(crate) fn set_speakers(s: &mut Surveillance, positions: &[[u8; 8]]) {
    s.emergency_marks.set_speakers(positions);
}

/// Sets the sectors the position of this scope holds, or none (OA-FLT-063).
pub(crate) fn set_scope_sectors(s: &mut Surveillance, held: Option<Vec<[u8; 8]>>) {
    s.scope_sectors = held;
}

/// The sectors the position of this scope holds; none when no position is known.
pub(crate) fn surveillance_scope_sectors(s: &Surveillance) -> Option<&[[u8; 8]]> {
    s.scope_sectors.as_deref()
}

/// Whether 3 NM separation applies to the aircraft as the last frame classified it: eligible, and
/// 3 NM the minimum where it is.
pub(crate) fn ring_eligible(s: &Surveillance, address: u32) -> bool {
    s.separation.is_ring(address)
}

/// Whether the position check holds the aircraft's reported position suspect.
pub(crate) fn position_doubtful(s: &Surveillance, address: u32) -> bool {
    s.adsb_check
        .as_deref()
        .is_some_and(|check| check.is_doubtful(address))
}
