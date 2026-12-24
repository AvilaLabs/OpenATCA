//! The state digest of a frame in the input log's evidence (shell). The lists that grow with
//! traffic (tracks and their flags, controller target rows, flight operation outcomes, the
//! conflict alerts, suppressed alerts, feeds) are written as fixed-width bytes; the rest of the
//! frame is its `Debug` text, streamed into the same hash. A domain string and a version byte
//! start the hash, so it cannot be mistaken for any other digest.
//!
//! Each canonical type is taken apart by a pattern with no `..`: a new field does not compile
//! until it is written here.

use crate::flight::{AdapterRefusal, FlightApplyOutcome};
use crate::runtime::{FlightEvidence, RegionalFrame, VerticalNote};
use crate::surveillance::ObservedTrack;
use oa_ca::{Alert, AltLost};
use oa_display::core::safety::{FeedState, FeedStatus};
use oa_display::interaction::{FlightIdentity, TargetView};
use oa_flight::trajectory::VerticalProfileOutput;
use oa_flight::Outcome;
use oa_safety::inhibit::Suppressed;
use oa_safety::net::NetId;
use std::fmt::Write as _;

const DOMAIN: &[u8] = b"openatca.regional-frame-state\0";
/// Bumped when the canonical form or the choice of canonical lists changes.
const VERSION: u8 = 2;
const CHUNK: usize = 8192;

/// A byte sink that feeds a SHA-256 state in blocks. `Debug` text is written to it through
/// `fmt::Write`, so a value's text is hashed as it is produced and never held as one String.
pub(crate) struct DigestWriter {
    hash: oa_sha256::Sha256,
    pending: Vec<u8>,
    /// Bytes written so far.
    total: u64,
}

impl DigestWriter {
    pub(crate) fn new() -> Self {
        Self {
            hash: oa_sha256::Sha256::new(),
            pending: Vec::with_capacity(CHUNK),
            total: 0,
        }
    }

    fn drain(&mut self) {
        // The hash fails only past its message bound (2^61 bytes), which no frame reaches.
        let _ = self.hash.update(&self.pending);
        self.pending.clear();
    }

    #[inline]
    fn put(&mut self, bytes: &[u8]) {
        self.total = self
            .total
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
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

    /// A float as its raw bits, the sign of zero included. Every NaN is the one canonical NaN
    /// first: which NaN an invalid operation makes (its sign and payload) differs between
    /// x86-64 and arm64, so it is not state and must not reach the hash.
    fn f32(&mut self, value: f32) {
        self.u32(oa_math::canon_nan_f32(value).to_bits());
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
        later_ds,
        area_shown,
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
    // Only where they are not 0: every other digest is what it was before the fields were.
    if *later_ds != 0 {
        w.u8(*later_ds);
    }
    if *area_shown != 0 {
        w.u32(*area_shown);
    }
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

/// A string or byte array: its length, then its bytes.
fn bytes(w: &mut DigestWriter, value: &[u8]) {
    w.len(value.len());
    w.put(value);
}

/// An optional value: one tag byte, then the payload only when present.
fn option<T>(w: &mut DigestWriter, value: &Option<T>, write: fn(&mut DigestWriter, &T)) {
    match value {
        None => w.u8(0),
        Some(inner) => {
            w.u8(1);
            write(w, inner);
        }
    }
}

/// A value's `Debug` text, then a 0xFF byte, which valid UTF-8 never holds: the text needs no
/// length, and the next field cannot run into it.
fn text<T: std::fmt::Debug + ?Sized>(w: &mut DigestWriter, value: &T) {
    // The sink never fails.
    let _ = write!(w, "{value:?}");
    w.u8(0xFF);
}

/// An optional value kept as text: a tag byte, then its text only when present.
fn option_text<T: std::fmt::Debug>(w: &mut DigestWriter, value: &Option<T>) {
    match value {
        None => w.u8(0),
        Some(inner) => {
            w.u8(1);
            text(w, inner);
        }
    }
}

/// One flight evidence row with the profile its index resolves to, as the frame's text prints
/// it. The row's own fields are bytes. The plan view, the trajectory, a route refusal, a refusal
/// code and the resolved profile are nested types that stay text, and are present only for a
/// flight that matched a plan.
fn flight_row(w: &mut DigestWriter, row: &FlightEvidence, profile: Option<&VerticalProfileOutput>) {
    let FlightEvidence {
        address,
        claimants,
        view,
        trajectory,
        vertical_profile,
        vertical_note,
        refusal,
    } = row;
    w.u32(*address);
    w.u64(u64::try_from(*claimants).unwrap_or(u64::MAX));
    option_text(w, view);
    option_text(w, trajectory);
    w.u32(*vertical_profile);
    match vertical_note {
        VerticalNote::None => w.u8(0),
        VerticalNote::Static(words) => {
            w.u8(1);
            bytes(w, words.as_bytes());
        }
        VerticalNote::RouteInputUnavailable => w.u8(2),
        VerticalNote::Refused(code) => {
            w.u8(3);
            text(w, code);
        }
    }
    option_text(w, refusal);
    option_text(w, &profile);
}

fn identity(w: &mut DigestWriter, value: &FlightIdentity) {
    let FlightIdentity {
        gufi,
        aircraft_address,
        centre,
        plan_id,
    } = value;
    // Fixed-size arrays: their length is their type, so no length is written.
    w.put(gufi);
    w.u32(*aircraft_address);
    w.put(centre);
    w.put(plan_id);
}

fn target_view(w: &mut DigestWriter, value: &TargetView) {
    let TargetView {
        address,
        generation,
        identity_claims,
        identity_present,
        reserved,
        identity: flight,
    } = value;
    w.u32(*address);
    w.u32(*generation);
    w.u16(*identity_claims);
    w.u8(*identity_present);
    w.u8(*reserved);
    identity(w, flight);
}

fn flight_outcome(w: &mut DigestWriter, value: &Outcome) {
    match value {
        Outcome::Applied => w.u8(0),
        Outcome::Unchanged => w.u8(1),
        Outcome::Refused(reason) => {
            w.u8(2);
            w.u8(*reason);
        }
    }
}

fn adapter_refusal(w: &mut DigestWriter, value: &AdapterRefusal) {
    w.u8(match value {
        AdapterRefusal::OwnerChangeRequiresTake => 0,
        AdapterRefusal::AcceptingUnitIsNotOfferedTarget => 1,
        AdapterRefusal::TakingUnitIsNotOfferedTarget => 2,
        AdapterRefusal::OfferRequiresCurrentOwner => 3,
        AdapterRefusal::FailingUnitIsNotOfferingOwner => 4,
    });
}

fn flight_apply(w: &mut DigestWriter, value: &FlightApplyOutcome) {
    let FlightApplyOutcome {
        operation,
        adapter_refusal: refusal,
        ignored_non_flight_event,
    } = value;
    option(w, operation, flight_outcome);
    option(w, refusal, adapter_refusal);
    w.u8(u8::from(*ignored_non_flight_event));
}

fn net(w: &mut DigestWriter, value: &NetId) {
    w.u8(match value {
        NetId::ConflictAlert => 0,
        NetId::Msaw => 1,
        NetId::AreaProximity => 2,
        NetId::ApproachPath => 3,
    });
}

fn suppressed(w: &mut DigestWriter, value: &Suppressed) {
    let Suppressed {
        time_ns,
        alert_start_ns,
        inhibition_id,
        addr_a,
        addr_b,
        lat_e7,
        lon_e7,
        net: net_id,
        source,
    } = value;
    w.i64(*time_ns);
    w.i64(*alert_start_ns);
    w.u32(*inhibition_id);
    w.u32(*addr_a);
    w.u32(*addr_b);
    w.i32(*lat_e7);
    w.i32(*lon_e7);
    net(w, net_id);
    w.u8(*source);
}

fn feed(w: &mut DigestWriter, value: &FeedStatus) {
    let FeedStatus { name, state } = value;
    w.put(name);
    match state {
        FeedState::Live => w.u8(0),
        FeedState::Slow { age_ms } => {
            w.u8(1);
            w.u32(*age_ms);
        }
        FeedState::Lost { age_ms } => {
            w.u8(2);
            w.u32(*age_ms);
        }
        FeedState::NoMessageSeen => w.u8(3),
        FeedState::RejectedInput { count } => {
            w.u8(4);
            w.u64(*count);
        }
        FeedState::ClockMismatch => w.u8(5),
        FeedState::SlowAgeOverflow => w.u8(6),
        FeedState::LostAgeOverflow => w.u8(7),
        FeedState::Disconnected => w.u8(8),
        FeedState::CoverageLimited => w.u8(9),
        FeedState::InvalidHealth => w.u8(10),
        FeedState::RegistrationSuspect { events } => {
            w.u8(11);
            w.u64(*events);
        }
        FeedState::RegistrationNotConverging { events } => {
            w.u8(12);
            w.u64(*events);
        }
        FeedState::RegistrationMore { radars } => {
            w.u8(13);
            w.u64(*radars);
        }
        FeedState::NoticesMore { notices } => {
            w.u8(14);
            w.u64(*notices);
        }
    }
}

fn list<T>(w: &mut DigestWriter, items: &[T], write: fn(&mut DigestWriter, &T)) {
    w.len(items.len());
    for item in items {
        write(w, item);
    }
}

/// The lists of a frame that are written as bytes, moved out of it for the length of the digest.
struct Lists {
    tracks: Vec<ObservedTrack>,
    flags: Vec<u16>,
    ca_open: Vec<Alert>,
    ca_closed: Vec<Alert>,
    ca_altitude_lost: Vec<AltLost>,
    ca_suppressed: Vec<Suppressed>,
    feeds: Vec<FeedStatus>,
    controller_views: Vec<TargetView>,
    flight_operations: Vec<FlightApplyOutcome>,
    flights: Vec<FlightEvidence>,
}

impl Lists {
    /// Moves the lists out of `frame`, leaving them empty.
    fn take(frame: &mut RegionalFrame) -> Self {
        let s = &mut frame.surveillance;
        Self {
            tracks: std::mem::take(&mut s.tracks),
            flags: std::mem::take(&mut s.flags),
            ca_open: std::mem::take(&mut s.ca_open),
            ca_closed: std::mem::take(&mut s.ca_closed),
            ca_altitude_lost: std::mem::take(&mut s.ca_altitude_lost),
            ca_suppressed: std::mem::take(&mut s.ca_suppressed),
            feeds: std::mem::take(&mut s.feeds),
            controller_views: std::mem::take(&mut frame.controller_views),
            flight_operations: std::mem::take(&mut frame.flight_operations),
            flights: std::mem::take(&mut frame.flights),
        }
    }

    /// Puts every list back. The pattern has no `..`: a list added to the struct and not put back
    /// does not compile.
    fn restore(self, frame: &mut RegionalFrame) {
        let Self {
            tracks,
            flags,
            ca_open,
            ca_closed,
            ca_altitude_lost,
            ca_suppressed,
            feeds,
            controller_views,
            flight_operations,
            flights,
        } = self;
        let s = &mut frame.surveillance;
        s.tracks = tracks;
        s.flags = flags;
        s.ca_open = ca_open;
        s.ca_closed = ca_closed;
        s.ca_altitude_lost = ca_altitude_lost;
        s.ca_suppressed = ca_suppressed;
        s.feeds = feeds;
        frame.controller_views = controller_views;
        frame.flight_operations = flight_operations;
        frame.flights = flights;
    }
}

/// The bytes each canonical list contributes, for the cost report.
#[cfg(test)]
pub(crate) fn list_bytes(frame: &mut RegionalFrame) -> Vec<(&'static str, u64)> {
    let lists = Lists::take(frame);
    let vertical = &frame.vertical_profiles;
    let size = |write: &dyn Fn(&mut DigestWriter)| {
        let mut w = DigestWriter::new();
        write(&mut w);
        w.total
    };
    let out = vec![
        ("tracks", size(&|w| list(w, &lists.tracks, track))),
        (
            "flags",
            size(&|w| {
                w.len(lists.flags.len());
                for flag in &lists.flags {
                    w.u16(*flag);
                }
            }),
        ),
        ("ca_open", size(&|w| list(w, &lists.ca_open, alert))),
        ("ca_closed", size(&|w| list(w, &lists.ca_closed, alert))),
        (
            "ca_suppressed",
            size(&|w| list(w, &lists.ca_suppressed, suppressed)),
        ),
        ("feeds", size(&|w| list(w, &lists.feeds, feed))),
        (
            "controller_views",
            size(&|w| list(w, &lists.controller_views, target_view)),
        ),
        (
            "flight_operations",
            size(&|w| list(w, &lists.flight_operations, flight_apply)),
        ),
        (
            "flights",
            size(&|w| {
                w.len(lists.flights.len());
                for row in &lists.flights {
                    flight_row(w, row, vertical.get(row.vertical_profile));
                }
            }),
        ),
    ];
    lists.restore(frame);
    out
}

/// The digest of the table of entries that wait for their record and of the outbox behind it: state,
/// as it decides what later inputs do. Mixed into a frame's state only in a session that defers its
/// entries, so that no other session's digest moves.
pub(crate) fn pending_state_digest(pending: &crate::entry_pending::PendingEntries) -> [u8; 32] {
    let mut w = DigestWriter::new();
    pending.write_state(&mut |bytes| w.put(bytes));
    w.finish()
}

/// The state digest of one frame: the domain and version, the canonical lists in a fixed order,
/// then the frame's `Debug` text with those lists emptied. The lists are moved out of the frame
/// with `mem::take` for the call and put back by `Lists::restore` before it returns; nothing
/// between the two can return early, so no path leaves a list lost.
pub(crate) fn state_digest(frame: &mut RegionalFrame) -> [u8; 32] {
    let lists = Lists::take(frame);
    let mut w = DigestWriter::new();
    w.put(DOMAIN);
    w.u8(VERSION);
    list(&mut w, &lists.tracks, track);
    w.len(lists.flags.len());
    for flag in &lists.flags {
        w.u16(*flag);
    }
    list(&mut w, &lists.ca_open, alert);
    list(&mut w, &lists.ca_closed, alert);
    list(&mut w, &lists.ca_altitude_lost, altitude_lost);
    list(&mut w, &lists.ca_suppressed, suppressed);
    list(&mut w, &lists.feeds, feed);
    list(&mut w, &lists.controller_views, target_view);
    list(&mut w, &lists.flight_operations, flight_apply);
    w.len(lists.flights.len());
    for row in &lists.flights {
        flight_row(&mut w, row, frame.vertical_profile(row));
    }
    // The rest of the frame as text; the lists above print as empty. The sink never fails.
    let _ = write!(w, "{:?}", &*frame);
    let digest = w.finish();
    lists.restore(frame);
    digest
}

#[cfg(test)]
#[path = "input_log_state_chunk_tests.rs"]
mod chunk_tests;
