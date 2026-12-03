//! The state digest of a frame in the input log's evidence (shell). The lists that grow with
//! traffic (tracks, their flags, the conflict alerts) are written as fixed-width bytes; the rest of
//! the frame is its `Debug` text, streamed into the same hash. A domain string and a version byte
//! start the hash, so it cannot be mistaken for any other digest.
//!
//! Each canonical type is taken apart by a pattern with no `..`: a new field does not compile
//! until it is written here.

use crate::runtime::RegionalFrame;
use crate::surveillance::ObservedTrack;
use oa_ca::{Alert, AltLost};
use std::fmt::Write as _;

const DOMAIN: &[u8] = b"openatca.regional-frame-state\0";
/// Bumped when the canonical form or the choice of canonical lists changes.
const VERSION: u8 = 1;
const CHUNK: usize = 8192;

/// A byte sink that feeds a SHA-256 state in blocks. `Debug` text is written to it through
/// `fmt::Write`, so a value's text is hashed as it is produced and never held as one String.
pub(crate) struct DigestWriter {
    hash: oa_sha256::Sha256,
    pending: Vec<u8>,
}

impl DigestWriter {
    pub(crate) fn new() -> Self {
        Self {
            hash: oa_sha256::Sha256::new(),
            pending: Vec::with_capacity(CHUNK),
        }
    }

    fn drain(&mut self) {
        // The hash fails only past its message bound (2^61 bytes), which no frame reaches.
        let _ = self.hash.update(&self.pending);
        self.pending.clear();
    }

    fn put(&mut self, bytes: &[u8]) {
        if bytes.len() >= CHUNK {
            self.drain();
            let _ = self.hash.update(bytes);
            return;
        }
        if self.pending.len().saturating_add(bytes.len()) > CHUNK {
            self.drain();
        }
        self.pending.extend_from_slice(bytes);
    }

    pub(crate) fn finish(mut self) -> [u8; 32] {
        self.drain();
        self.hash.finalize()
    }

    fn u8(&mut self, value: u8) {
        self.put(&[value]);
    }

    fn u16(&mut self, value: u16) {
        self.put(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.put(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.put(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.put(&value.to_le_bytes());
    }

    fn i64(&mut self, value: i64) {
        self.put(&value.to_le_bytes());
    }

    /// A float as its raw bits: NaN payloads and the sign of zero are part of the state.
    fn f32(&mut self, value: f32) {
        self.u32(value.to_bits());
    }

    /// The length that starts every list.
    fn len(&mut self, len: usize) {
        self.u64(u64::try_from(len).unwrap_or(u64::MAX));
    }
}

impl std::fmt::Write for DigestWriter {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.put(text.as_bytes());
        Ok(())
    }
}

/// The SHA-256 of `format!("{value:?}")`, byte for byte, without building the String.
pub(crate) fn debug_sha256<T: std::fmt::Debug + ?Sized>(value: &T) -> [u8; 32] {
    let mut sink = DigestWriter::new();
    // The sink never fails.
    let _ = write!(sink, "{value:?}");
    sink.finish()
}

fn track(w: &mut DigestWriter, value: &ObservedTrack) {
    let ObservedTrack {
        state_ns,
        newest_source_ns,
        address,
        lat_e7,
        lon_e7,
        altitude_ft,
        vertical_rate_fpm,
        east_mmps,
        north_mmps,
        r95_mm,
    } = value;
    w.i64(*state_ns);
    w.i64(*newest_source_ns);
    w.u32(*address);
    w.i32(*lat_e7);
    w.i32(*lon_e7);
    w.i32(*altitude_ft);
    w.i32(*vertical_rate_fpm);
    w.i32(*east_mmps);
    w.i32(*north_mmps);
    w.u32(*r95_mm);
}

fn alert(w: &mut DigestWriter, value: &Alert) {
    let Alert {
        addr_a,
        addr_b,
        start_ns,
        end_ns,
        peak_ns,
        ttl_first_s,
        ttl_peak_s,
        h_now_peak_m,
        h_miss_peak_m,
        min_h_miss_m,
        min_v_miss_ft,
        h_eff_m,
        v_eff_ft,
        alt_ft,
        lat_e7,
        lon_e7,
        ticks_conflict,
        ticks_current,
        ticks_unevaluated,
        flags,
        ground_either,
    } = value;
    w.u32(*addr_a);
    w.u32(*addr_b);
    w.i64(*start_ns);
    w.i64(*end_ns);
    w.i64(*peak_ns);
    w.f32(*ttl_first_s);
    w.f32(*ttl_peak_s);
    w.f32(*h_now_peak_m);
    w.f32(*h_miss_peak_m);
    w.f32(*min_h_miss_m);
    w.f32(*min_v_miss_ft);
    w.f32(*h_eff_m);
    w.f32(*v_eff_ft);
    w.f32(*alt_ft);
    w.i32(*lat_e7);
    w.i32(*lon_e7);
    w.u32(*ticks_conflict);
    w.u32(*ticks_current);
    w.u32(*ticks_unevaluated);
    w.u16(*flags);
    w.u8(*ground_either);
}

fn altitude_lost(w: &mut DigestWriter, value: &AltLost) {
    let AltLost {
        t_ns,
        addr,
        last_alt_ft,
        lat_e7,
        lon_e7,
        flags,
        ground,
    } = value;
    w.i64(*t_ns);
    w.u32(*addr);
    w.f32(*last_alt_ft);
    w.i32(*lat_e7);
    w.i32(*lon_e7);
    w.u8(*flags);
    w.u8(*ground);
}

fn list<T>(w: &mut DigestWriter, items: &[T], write: fn(&mut DigestWriter, &T)) {
    w.len(items.len());
    for item in items {
        write(w, item);
    }
}

/// The state digest of one frame: the domain and version, the canonical lists in a fixed order
/// (tracks, flags, open alerts, closed alerts, altitude losses), then the frame's `Debug` text
/// with those lists emptied. The lists are not in the text, so nothing is counted twice.
pub(crate) fn state_digest(frame: &RegionalFrame) -> [u8; 32] {
    let mut w = DigestWriter::new();
    w.put(DOMAIN);
    w.u8(VERSION);
    let surveillance = &frame.surveillance;
    list(&mut w, &surveillance.tracks, track);
    w.len(surveillance.flags.len());
    for flag in &surveillance.flags {
        w.u16(*flag);
    }
    list(&mut w, &surveillance.ca_open, alert);
    list(&mut w, &surveillance.ca_closed, alert);
    list(&mut w, &surveillance.ca_altitude_lost, altitude_lost);
    // The rest of the frame as text, from a copy with the canonical lists emptied. The copy holds
    // the lists' bytes once more for the length of the call, a fraction of the Debug text it saves.
    let mut rest = frame.clone();
    rest.surveillance.tracks.clear();
    rest.surveillance.flags.clear();
    rest.surveillance.ca_open.clear();
    rest.surveillance.ca_closed.clear();
    rest.surveillance.ca_altitude_lost.clear();
    // The sink never fails.
    let _ = write!(w, "{rest:?}");
    w.finish()
}
