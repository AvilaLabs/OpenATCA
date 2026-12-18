//! Shared by the tests: seeded frames and a way to build a frame by hand.
#![allow(
    dead_code,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used
)]

use oa_display_interface::*;

/// xorshift64*, so a seed always gives the same frame.
pub struct Rng(pub u64);

impl Rng {
    pub fn word(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.word() % n
    }

    pub fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        for b in &mut out {
            *b = self.word() as u8;
        }
        out
    }

    pub fn text(&mut self) -> Text {
        let len = self.below(TEXT_MAX as u64 + 1) as usize;
        let s: String = (0..len)
            .map(|_| char::from(0x20 + self.below(0x5F) as u8))
            .collect();
        Text::from_str_clipped(&s).0
    }
}

fn random_scope(r: &mut Rng, f: &mut PresentationFrame) -> Option<ScopeTarget> {
    if r.below(3) == 0 {
        return None;
    }
    let trail_len = r.below(17) as u8;
    let first_trail = f.trail_points.len() as u32;
    for _ in 0..trail_len {
        f.trail_points.push(TrailPoint {
            lat_e7: r.word() as i32,
            lon_e7: r.word() as i32,
        });
    }
    Some(ScopeTarget {
        alt_ft: r.word() as i32,
        ident_age_s: r.word() as u32,
        r95_m_bits: r.word() as u32,
        callsign: r.bytes(),
        track_ddeg: r.word() as u16,
        gs_dkt: r.word() as u16,
        reacq_age_s: r.word() as u16,
        ident: r.word() as u16,
        flags: r.word() as u16,
        vrate_fpm: r.word() as i16,
        ident_state: r.word() as u8,
        meas_age_s: r.word() as u16,
        trail_len,
        first_trail,
        detail: r.below(3) as u8,
        ground: r.below(4) as u8,
        claims: r.below(8) as u8,
        held: r.below(32) as u8,
        flight_callsign: r.bytes(),
        assigned_ft: r.word() as i32,
        interim_ft: r.word() as i32,
        owner: r.bytes(),
        ring: r.below(2) as u8,
    })
}

fn random_picture(r: &mut Rng, f: &mut PresentationFrame) {
    for _ in 0..r.below(4) {
        let count = r.below(INHIBIT_VERTICES_MAX as u64 + 1) as u8;
        let first_vertex = f.inhibit_points.len() as u32;
        for _ in 0..count {
            f.inhibit_points.push(TrailPoint {
                lat_e7: r.word() as i32,
                lon_e7: r.word() as i32,
            });
        }
        f.inhibits.push(InhibitArea {
            net: r.below(8) as u8,
            start_ns: r.word() as i64,
            end_ns: r.word() as i64,
            first_vertex,
            vertex_count: count,
            label: r.text(),
        });
    }
    for _ in 0..r.below(6) {
        let count = r.below(5) as u16;
        let first_point = f.overlay_points.len() as u32;
        for _ in 0..count {
            f.overlay_points.push(TrailPoint {
                lat_e7: r.word() as i32,
                lon_e7: r.word() as i32,
            });
        }
        f.overlays.push(Overlay {
            kind: r.below(12) as u8,
            state: r.word() as u8,
            a: r.word() as i32,
            b: r.word() as i32,
            c: r.word() as i32,
            d: r.word() as i32,
            e: r.word() as u32,
            id: r.bytes(),
            other: r.bytes(),
            first_point,
            point_count: count,
            text: r.text(),
        });
    }
    if r.below(4) != 0 {
        f.facts = Some(PictureFacts {
            newest_track_ns: r.word() as i64,
            frozen_limit_ns: r.word() as i64,
            flags: r.word() as u32,
            terrain_refused_caution: r.word() as u32,
            terrain_refused_warning: r.word() as u32,
        });
    }
}

pub fn random_frame(seed: u64) -> PresentationFrame {
    let mut r = Rng(seed | 1);
    let mut f = PresentationFrame::default();
    f.header.minor = r.below(3) as u16;
    f.header.build_id = r.bytes();
    f.header.adaptation = r.bytes();
    f.header.sequence = r.word();
    f.header.engine_time_ns = r.word() as i64;
    for _ in 0..r.below(20) {
        let scope = random_scope(&mut r, &mut f);
        f.tracks.push(TrackRecord {
            key: r.word() as u32,
            key_kind: r.below(2) as u8,
            lat_e7: r.word() as i32,
            lon_e7: r.word() as i32,
            altitude_ft: r.word() as i32,
            altitude_kind: r.below(2) as u8,
            east_mmps: r.word() as i32,
            north_mmps: r.word() as i32,
            vertical_rate_fpm: r.word() as i32,
            callsign: r.bytes(),
            beacon_code: r.word() as u16,
            beacon_state: r.word() as u8,
            source_mix: r.word() as u8,
            doubt: r.word() as u32,
            r95_mm: r.word() as u32,
            meas_age_ms: r.word() as u32,
            scope,
        });
    }
    for _ in 0..r.below(10) {
        f.flights.push(FlightRecord {
            key: r.word() as u32,
            gufi: r.bytes(),
            callsign: r.bytes(),
            join: r.below(4) as u8,
            plan_state: r.word() as u8,
            assigned_ft: r.word() as i32,
            interim_ft: r.word() as i32,
            departure: r.bytes(),
            destination: r.bytes(),
            owner: r.bytes(),
            handoff_state: r.word() as u8,
            handoff_from: r.bytes(),
            handoff_to: r.bytes(),
            handoff_accepted_by: r.bytes(),
            pointout: r.below(2) as u8,
            doubt: r.word() as u8,
        });
    }
    for _ in 0..r.below(12) {
        f.alerts.push(AlertRecord {
            net: r.below(10) as u8,
            key_a: r.word() as u32,
            key_b: r.word() as u32,
            start_ns: r.word() as i64,
            grade: r.below(4) as u8,
            ack: r.below(3) as u8,
            flags: r.below(2) as u8,
            rank: r.word() as u16,
            mark_a: r.word() as u32,
            mark_b: r.word() as u32,
            margin: r.word() as i32,
            msg: r.word() as u16,
            key_c: r.word() as u32,
            text: r.text(),
            doubt: r.below(2) as u8,
            tie: r.below(2) as u8,
            state: r.below(4) as u8,
        });
    }
    for _ in 0..r.below(12) {
        f.statuses.push(StatusRecord {
            rank: r.word() as u16,
            kind: r.word() as u8,
            subject: r.word() as u8,
            flags: r.below(2) as u8,
            next_step: r.below(2) as u8,
            msg: r.word() as u16,
            text: r.text(),
        });
    }
    for _ in 0..r.below(12) {
        f.lists.push(ListRow {
            list: r.below(8) as u8,
            state: r.word() as u8,
            ident: r.bytes(),
            other: r.bytes(),
            time_ns: r.word() as i64,
            number: r.word() as i32,
            msg: r.word() as u16,
            text: r.text(),
        });
    }
    for _ in 0..r.below(6) {
        f.entries.push(EntryResult {
            entry_seq: r.word(),
            channel: r.below(2) as u8,
            state: r.below(7) as u8,
            next_step: r.below(2) as u8,
            msg: r.word() as u16,
            text: r.text(),
        });
    }
    for _ in 0..r.below(4) {
        let count = r.below(5) as u16;
        let first = f.route_points.len() as u32;
        for _ in 0..count {
            f.route_points.push(RoutePoint {
                lat_e7: r.word() as i32,
                lon_e7: r.word() as i32,
                ident: r.word().to_le_bytes(),
            });
        }
        f.routes.push(RouteRecord {
            key: r.word() as u32,
            gufi: [r.word() as u8; 16],
            eta_state: r.below(3) as u8,
            eta_ns: r.word() as i64,
            eta_fix: r.word().to_le_bytes(),
            total_points: count + r.below(3) as u16,
            first_point: first,
            point_count: count,
        });
    }
    random_picture(&mut r, &mut f);
    for _ in 0..r.below(4) {
        let phase = r.below(4) as u8;
        f.aural.push(AuralEvent {
            kind: 1 + r.below(5) as u8,
            net: r.below(10) as u8,
            key_a: r.word() as u32,
            key_b: r.word() as u32,
            key_c: r.word() as u32,
            alert_start_ns: r.word() as i64,
            grade: r.below(4) as u8,
            phase,
            stop_reason: if phase == AURAL_STOP {
                1 + r.below(3) as u8
            } else {
                0
            },
            start_ns: r.word() as i64,
        });
    }
    if !f.aural.is_empty() {
        // The encoder states minor 2 for a frame with aural events.
        f.header.minor = f.header.minor.max(INTERFACE_MINOR_AURAL);
    }
    f
}

/// The frame as bytes.
pub fn encoded(f: &PresentationFrame) -> Vec<u8> {
    let mut out = Vec::new();
    encode(f, &mut out).unwrap();
    out
}

/// `bytes` with one more section after the last, the header's count and length corrected and the
/// digest written again, as an engine of a later minor version would write it.
pub fn with_section(bytes: &[u8], tag: u16, flags: u16, body: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    let count = u32::from_le_bytes(out[12..16].try_into().unwrap()) + 1;
    out[12..16].copy_from_slice(&count.to_le_bytes());
    redigest(&mut out);
    out
}

/// Writes the length and the digest the bytes call for.
pub fn redigest(out: &mut [u8]) {
    let len = out.len() as u32;
    out[8..12].copy_from_slice(&len.to_le_bytes());
    let d = frame_digest(out).unwrap();
    out[96..128].copy_from_slice(&d);
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
