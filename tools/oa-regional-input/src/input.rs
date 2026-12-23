//! Strict line parser for the bounded normalized-input protocol. Shell (B1, B3, B7).
//!
//! This is an explicit normalized-input adapter, not a raw FAA recording reader. The reader
//! rejects malformed rows whole and never repairs values. Input and row bounds are checked
//! before parsing or storing data (RULESET C6, C7, E5, E6, E8).

use oa_flight::FlightKey;
use oa_track::source_contract::ReportKind;

/// Maximum bytes in one protocol line, excluding its line ending.
pub const MAX_EVENT_LINE_BYTES: usize = 768;
/// Maximum route fixes carried by one normalized route event.
pub const MAX_ROUTE_FIXES: usize = 16;
/// Maximum bytes in one source label or fix name.
pub const MAX_LABEL_BYTES: usize = 8;
/// Maximum bytes preserved from one filed route expression. Route interpretation belongs to the
/// independent route converter; this adapter retains bounded source text only. 1,024 is the
/// route-text translator's own limit (`MAX_NAS_ROUTE_TEXT_BYTES`); the longest NAS route text of
/// the 10 Dec 2026 15:00 to 16:00 UTC whole-NAS hour was 305 bytes, so a text of that hour fits
/// with room.
pub const MAX_FILED_ROUTE_BYTES: usize = 1024;
/// `FiledRoute::requested_altitude_ft` when the plan carried no simple requested altitude.
pub const NO_REQUESTED_ALTITUDE: i32 = i32::MIN;
/// The most route-text bytes one [`RouteTexts`] holds: the largest receipt group an offline input
/// may have (8,192 events) of texts of the longest length. A text longer than
/// [`MAX_FILED_ROUTE_BYTES`], or one that would pass this total, is refused.
pub const MAX_ROUTE_TEXT_BYTES: usize = 8_192 * MAX_FILED_ROUTE_BYTES;

/// Where the text of a filed route, or the fix of an active cursor, sits: `len` bytes at offset
/// `at` of the [`RouteTexts`] that travels with the event (a receipt batch's, or the adaptation's
/// that made the event). The event holds this reference, not the text, so every event is the size
/// of its largest other variant (about 450 bytes) whatever the text's length: a route text is
/// rare among events and up to 1,024 bytes long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteTextRef {
    pub at: u32,
    pub len: u16,
}

impl RouteTextRef {
    /// `at` of a reference whose text was not kept: an event parsed with no [`RouteTexts`] to put
    /// it in. It names no text, so [`RouteTexts::get`] gives none, and the session refuses the
    /// event.
    pub const UNATTACHED: u32 = u32::MAX;

    /// A reference to no kept text, of the length the row gave.
    pub const fn unattached(len: u16) -> Self {
        Self {
            at: Self::UNATTACHED,
            len,
        }
    }
}

/// The route texts of a group of events, in one buffer: a text is appended once and read by its
/// [`RouteTextRef`]. A reused value keeps its capacity (`clear` does not free), so a steady stream
/// of route texts allocates nothing after the buffer has grown to its largest group. An empty
/// value holds no allocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteTexts {
    bytes: Vec<u8>,
}

impl RouteTexts {
    /// An empty store; nothing is allocated until a text is pushed.
    pub const fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    /// Appends `text` and returns where it sits. Refused when it is longer than
    /// [`MAX_FILED_ROUTE_BYTES`] or would take the store past [`MAX_ROUTE_TEXT_BYTES`].
    pub fn push(&mut self, text: &[u8]) -> Result<RouteTextRef, InputError> {
        let len = u16::try_from(text.len()).map_err(|_| InputError::InvalidLabel)?;
        if text.len() > MAX_FILED_ROUTE_BYTES
            || self.bytes.len().saturating_add(text.len()) > MAX_ROUTE_TEXT_BYTES
        {
            return Err(InputError::InvalidLabel);
        }
        let at = u32::try_from(self.bytes.len()).map_err(|_| InputError::InvalidLabel)?;
        self.bytes.extend_from_slice(text);
        Ok(RouteTextRef { at, len })
    }

    /// The text `reference` names, or none when it names no text of this store.
    pub fn get(&self, reference: RouteTextRef) -> Option<&[u8]> {
        let start = usize::try_from(reference.at).ok()?;
        let end = start.checked_add(usize::from(reference.len))?;
        self.bytes.get(start..end)
    }

    /// Empties the store, keeping its capacity.
    pub fn clear(&mut self) {
        self.bytes.clear();
    }

    /// Bytes held.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// True when no text is held.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Bytes the store can hold before it grows.
    pub fn capacity(&self) -> usize {
        self.bytes.capacity()
    }
}

/// Input source category. The stable order is used only for equal-receipt event ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceKind {
    Surveillance,
    Flight,
    Route,
    Weather,
    Adaptation,
}
// A7.2: cold enum, size guard waived; protocol selector.

/// Stable report label for one normalized source kind.
pub fn source_name(source: SourceKind) -> &'static str {
    match source {
        SourceKind::Surveillance => "SURVEILLANCE",
        SourceKind::Flight => "FLIGHT",
        SourceKind::Route => "ROUTE",
        SourceKind::Weather => "WEATHER",
        SourceKind::Adaptation => "ADAPTATION",
    }
}

/// Positive aircraft/flight identity supplied by the normalized source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Zero is explicit absence on raw positions/feed status, never a positive flight binding.
    pub flight_gufi: u128,
    /// Full address including the non-ICAO marker. Zero is explicit unknown for an unbound
    /// non-address flight update or a feed status; it is never an aircraft identity.
    pub aircraft_address: u32,
}
// A7.2: cold struct, size guard waived; one normalized event key.

/// One checked route fix, identified by name and region, with normalized coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteFixInput {
    pub name: [u8; 8],
    pub region: [u8; 4],
    pub latitude_e7: i32,
    pub longitude_e7: i32,
}
// A7.2: cold struct, size guard waived; route geometry is capped at 16 fixes per event.

/// Flight operation supplied by the normalized source adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightOperation {
    SetPlan {
        plan_id: [u8; 12],
        status: u8,
    },
    Depart,
    Complete,
    Cancel,
    Drop,
    /// Full-key form used when the source identity is NAM flight-plan identity rather than GUFI.
    SetPlanByKey {
        key: FlightKey,
        plan_id: [u8; 12],
        status: u8,
    },
    CancelPlanByKey {
        key: FlightKey,
        plan_id: [u8; 12],
    },
    AssignAltitude {
        altitude_ft: i32,
    },
    ClearAssignedAltitude,
    /// An assigned altitude of a form that is not one altitude: VFR on top plus (`a_ft`), VFR (no
    /// altitude) or a block (`a_ft` to `b_ft`), as the `ALT_*` codes of the flight table (row w5-03).
    AssignAltitudeForm {
        form: u8,
        a_ft: i32,
        b_ft: i32,
    },
    /// An altitude of a form the input has no operation for (an altitude at a fix, an interim
    /// altitude of any form but one altitude): it is read as no altitude and marked in doubt, never
    /// given a value (row w5-03).
    AltitudeFormNotCarried {
        interim: bool,
    },
    SetInterimAltitude {
        altitude_ft: Option<i32>,
    },
    SetOwner {
        unit: [u8; 8],
    },
    /// SFDPS controlling-unit code and sector as distinct padded source fields.
    SetOwnerParts {
        unit_code: [u8; 4],
        sector_code: [u8; 4],
    },
    /// The controlling unit of the session's own centre's copy of a flight in the recorded SFDPS
    /// feed, as the unit code and sector code of the feed. The feed stands for what controllers did,
    /// so it sets the owner without a take (row w5-03); the console's changes keep the take rule.
    SetOwnerFromFeed {
        unit_code: [u8; 4],
        sector_code: [u8; 4],
    },
    SetOwnerByKey {
        key: FlightKey,
        unit: [u8; 8],
    },
    SetAddress,
    /// The ICAO aircraft type designator (OA-FLT-082), zero padded. The flight table refuses a
    /// value that is not a designator and counts it.
    SetAircraftType {
        code: [u8; 4],
    },
    /// The beacon (Mode 3/A) code assigned to the plan, as the number its four octal digits make
    /// (OA-FLT-083). The flight table refuses 0000 and counts it.
    SetBeacon {
        code: u16,
    },
    /// The flight source still reports the flight at the event's source time (`oa_flight::OP_LIVE`,
    /// OA-REG-002). It carries no plan field: the flight table applies it only when its time is
    /// 10 s or more after the last one applied.
    Live,
    /// Marks the fields in the `oa_flight::DOUBT_*` mask as not currently known. Sets bits only;
    /// a later valid value for a field clears its bit.
    SetDoubt {
        mask: u8,
    },
    /// Marks the fields in the `oa_flight::DOUBT_*` mask of the flight of a full key as not
    /// currently known (`stands`), or takes the marks off: the exchange with a neighbour, which
    /// set them, says that they no longer stand (row w4-17).
    DoubtByKey {
        key: FlightKey,
        mask: u8,
        stands: bool,
    },
    SetIdentity {
        callsign: [u8; 8],
        departure: [u8; 12],
        arrival: [u8; 12],
    },
    Handoff {
        operation: HandoffOperation,
        unit: [u8; 8],
    },
    /// Shell-only NAM bridge operation carrying the exact flight-table key resolved by an
    /// explicit pending-RTI binding. This does not derive GUFI or join by callsign.
    HandoffByKey {
        key: FlightKey,
        operation: HandoffOperation,
        from_unit: [u8; 8],
        to_unit: [u8; 8],
    },
}
// A7.2: cold enum, size guard waived; one normalized operation.

/// Handoff state operation. Only `Take` transfers flight ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffOperation {
    /// A NAM RLA acknowledges/routs an offer; it does not mean controller acceptance.
    Update,
    Offer,
    Accept,
    Take,
    /// An initiating-center RTA retracts an offer. It differs from LRM failure.
    Retract,
    Fail,
}
// A7.2: cold enum, size guard waived; one normalized handoff operation.

/// A local controller request, distinct from authoritative upstream flight state. The runtime
/// revalidates the captured visible identity/generation and actor authority before applying it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperatorCommand {
    pub plan_id: [u8; 12],
    pub target_generation: u32,
    pub view_sequence: u32,
    pub actor_unit: u32,
    pub intent: oa_display::interaction::Intent,
}
// A7.2: cold offline normalized request, bounded by receipt/session limits.

/// What the source says about one position report's accuracy, in fixed point. The tracker takes
/// its measurement noise from this, never from a fixed value. Absent accuracy is
/// [`PositionAccuracy::UNKNOWN`]: the bound worse than the 14 CFR 91.227 minimum, never better.
// A7.2: cold offline input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionAccuracy {
    /// Per-axis 1-sigma position noise, millimetres (the NACp 95 % radius over 2.4477).
    pub pos_sigma_mm: u32,
    /// Per-axis 1-sigma velocity noise, millimetres per second; zero with no velocity.
    pub vel_sigma_mmps: u32,
    /// How far the velocity lags the position, milliseconds.
    pub vel_lag_ms: u32,
    /// The report carries a velocity (its `east_mmps` and `north_mmps` are meaningful).
    pub has_velocity: bool,
    /// The report fails the 14 CFR 91.227 bar (NACp under 8, NIC under 7, SIL under 3, version
    /// under 2, any of them unknown, or a source that is not ADS-B). It is tracked all the same.
    pub low_quality: bool,
    /// The kind of source the report came from (direct ADS-B, ADS-R, TIS-B, multilateration or
    /// other). It sets the sensor the tracker is told the report came from, so one kind cannot
    /// crowd out the others' shares (OA-TRK-451, OA-TRK-463). Text rows without a `KIND` token
    /// are direct ADS-B.
    pub kind: ReportKind,
}

impl PositionAccuracy {
    /// Unknown accuracy: 926 m (the NACp 5 bound, 95 %) over 2.4477 is 378.31 m per axis, and
    /// 10 m/s per axis for the velocity; flagged low quality.
    pub const UNKNOWN: Self = Self {
        pos_sigma_mm: 378_307,
        vel_sigma_mmps: 10_000,
        vel_lag_ms: 0,
        has_velocity: true,
        low_quality: true,
        kind: ReportKind::Direct,
    };
    /// A fixed 10 m and 2 m/s accuracy that passes the bar: for fixtures and tests that need a
    /// precise source. No recording or live path uses it.
    pub const FIXED_10M: Self = Self {
        pos_sigma_mm: 10_000,
        vel_sigma_mmps: 2_000,
        vel_lag_ms: 0,
        has_velocity: true,
        low_quality: false,
        kind: ReportKind::Direct,
    };

    /// The smallest accepted position sigma, millimetres: 1 m, under the NACp 11 bound (3 m at
    /// 95 %, 1.23 m per axis), so no row can claim an accuracy better than ADS-B reports.
    pub const MIN_POS_SIGMA_MM: u32 = 1_000;
    /// The largest accepted position sigma, millimetres (the NACp 1 bound over 2.4477 is about
    /// 7.6 km; 50 km leaves room and keeps the variance finite in `f32`).
    pub const MAX_POS_SIGMA_MM: u32 = 50_000_000;
    /// The largest accepted velocity sigma, millimetres per second.
    pub const MAX_VEL_SIGMA_MMPS: u32 = 1_000_000;
    /// The longest accepted velocity lag, milliseconds (the tracker's own limit).
    pub const MAX_VEL_LAG_MS: u32 = 10_000;

    /// True if every field is inside its bound and a velocity has a positive sigma.
    pub fn is_valid(&self) -> bool {
        (Self::MIN_POS_SIGMA_MM..=Self::MAX_POS_SIGMA_MM).contains(&self.pos_sigma_mm)
            && self.vel_lag_ms <= Self::MAX_VEL_LAG_MS
            && if self.has_velocity {
                (1..=Self::MAX_VEL_SIGMA_MMPS).contains(&self.vel_sigma_mmps)
            } else {
                self.vel_sigma_mmps == 0
            }
    }
}

/// One normalized event body. Coordinates/time units are fixed point or integer values.
// C6/A3: cold offline input, retained in receipt batches capped at 256 events. Keep the
// fixed 16-fix route inline rather than allocating a separate object for every route event.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Position {
        latitude_e7: i32,
        longitude_e7: i32,
        altitude_ft: Option<i32>,
        east_mmps: i32,
        north_mmps: i32,
        vertical_rate_fpm: Option<i32>,
        /// Optional callsign retained from this exact surveillance source observation.
        /// Absence is preserved for legacy/manual inputs; this is not an authentication claim.
        track_callsign: Option<[u8; 8]>,
        /// The report's own accuracy; the tracker's measurement noise comes from it.
        accuracy: PositionAccuracy,
        /// Mode 3/A code this report carries, as the 12-bit value of its four octal digits
        /// (`0o7700` is 4032), or `None` when the report carries none. Never a 0000 placeholder.
        squawk: Option<u16>,
    },
    /// Explicit source report that this address is on the ground; it carries no position.
    Ground,
    /// Admissible ordinary-position evidence without usable geometry for a tracker update.
    /// It clears older positive ground evidence but does not assert airborne or touch the filter.
    GroundUnknown,
    Flight(FlightOperation),
    Operator(OperatorCommand),
    Route {
        plan_id: [u8; 12],
        meter_fix: [u8; MAX_LABEL_BYTES],
        fix_count: u8,
        fixes: [RouteFixInput; MAX_ROUTE_FIXES],
    },
    /// Filed text with no adapter-guessed geometry. Conversion is owned by the route subsystem.
    FiledRoute {
        plan_id: [u8; 12],
        meter_fix: [u8; MAX_LABEL_BYTES],
        /// The route text, in the [`RouteTexts`] of the event's batch.
        text: RouteTextRef,
        /// The plan's simple requested altitude in feet, or [`NO_REQUESTED_ALTITUDE`]; the level
        /// a route text's airways are checked at.
        requested_altitude_ft: i32,
    },
    /// Explicit active suffix. The full qualified fix is parsed by the route adapter and the
    /// route-text digest must match the selected revision; no progress is inferred by proximity.
    ActiveCursor {
        plan_id: [u8; 12],
        route_payload_sha256: [u8; 32],
        /// The qualified fix, in the [`RouteTexts`] of the event's batch.
        fix: RouteTextRef,
    },
    FeedState {
        available: bool,
        reason: u8,
    },
    /// The ADS-B emergency or priority status an aircraft's transponder broadcasts (the 3-bit
    /// state of a type code 28 message, `oa_adsb::emergency`), from a surveillance source. It
    /// carries no position and touches no filter: the session keeps it for the alert of the
    /// aircraft's emergency (OA-TRK-460). 0 is no emergency and 1 to 7 are the states the
    /// message defines; a value above 7 is refused.
    EmergencyStatus {
        status: u8,
    },
}

/// The largest ADS-B emergency status (the state is three bits).
pub const MAX_EMERGENCY_STATUS: u8 = 7;

impl EventKind {
    /// Where the text of a filed route, or the fix of an active cursor, sits; none for any other
    /// kind of event.
    pub fn route_text(&self) -> Option<RouteTextRef> {
        match self {
            Self::FiledRoute { text, .. } => Some(*text),
            Self::ActiveCursor { fix, .. } => Some(*fix),
            _ => None,
        }
    }

    /// [`Self::route_text`], to be set.
    pub fn route_text_mut(&mut self) -> Option<&mut RouteTextRef> {
        match self {
            Self::FiledRoute { text, .. } => Some(text),
            Self::ActiveCursor { fix, .. } => Some(fix),
            _ => None,
        }
    }
}
// A7.2: cold enum, size guard waived; one normalized event body.

/// One validated input event. Source time is distinct from receipt time; only receipt time drives
/// session state. The reader rejects future source timestamps and source-clock regressions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalizedEvent {
    /// Exact receipt clock supplied by the source before an offline adapter applies its issue
    /// cutoff ceiling. For ordinary normalized rows this equals `receipt_ns`.
    pub input_receipt_ns: i64,
    pub receipt_ns: i64,
    pub source_ns: i64,
    pub sequence: u64,
    /// Explicit source-message identity for grouped flight operations. `None` preserves legacy
    /// normalized-event behavior, where each operation sequence is its own message.
    pub source_message_id: Option<u64>,
    pub source: SourceKind,
    pub identity: Identity,
    pub centre: [u8; 4],
    pub kind: EventKind,
}
// A7.2: cold struct, size guard waived; one normalized event.

/// Input-row failure with a stable reason for external reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    RowTooLong,
    BadFieldCount,
    BadVersion,
    UnknownSource,
    UnknownEvent,
    InvalidInteger,
    InvalidHex,
    EmptyIdentity,
    AddressOutOfRange,
    SourceAfterReceipt,
    InvalidCoordinate,
    InvalidCentre,
    InvalidLabel,
    TooManyFixes,
    InvalidOperation,
    InvalidFeedState,
    SourceEventMismatch,
    SealedTimestamp,
    /// A radar row of a version-2 recording that does not parse.
    RadarBadRow,
    /// A radar row over the protocol's line limit.
    RadarRowTooLong,
    /// A line of the file that is not valid UTF-8 (see [`recording_bytes`]).
    NotUtf8,
}
// A7.2: cold enum, size guard waived; one parser result.

fn part<'a>(parts: &[&'a str], index: usize) -> Result<&'a str, InputError> {
    parts.get(index).copied().ok_or(InputError::BadFieldCount)
}

fn parse_i64(text: &str) -> Result<i64, InputError> {
    text.parse::<i64>().map_err(|_| InputError::InvalidInteger)
}

fn parse_u64(text: &str) -> Result<u64, InputError> {
    text.parse::<u64>().map_err(|_| InputError::InvalidInteger)
}

fn parse_i32(text: &str) -> Result<i32, InputError> {
    text.parse::<i32>().map_err(|_| InputError::InvalidInteger)
}

fn parse_hex_u128(text: &str) -> Result<u128, InputError> {
    u128::from_str_radix(text, 16).map_err(|_| InputError::InvalidHex)
}

fn parse_hex_u32(text: &str) -> Result<u32, InputError> {
    u32::from_str_radix(text, 16).map_err(|_| InputError::InvalidHex)
}

fn field<const N: usize>(text: &str) -> Result<[u8; N], InputError> {
    if text.is_empty() || text.len() > N || !text.is_ascii() {
        return Err(InputError::InvalidLabel);
    }
    let mut out = [0u8; N];
    for (slot, byte) in out.iter_mut().zip(text.bytes()) {
        *slot = byte;
    }
    Ok(out)
}

fn alphanumeric_field<const N: usize>(text: &str) -> Result<[u8; N], InputError> {
    let padded = field::<N>(text)?;
    if !text.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(InputError::InvalidLabel);
    }
    Ok(padded)
}

fn optional_field<const N: usize>(text: &str) -> Result<[u8; N], InputError> {
    if text == "-" {
        Ok([0; N])
    } else {
        field::<N>(text)
    }
}

fn unit_code_field(text: &str) -> Result<[u8; 4], InputError> {
    let padded = field::<4>(text)?;
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'?')
    {
        return Err(InputError::InvalidLabel);
    }
    Ok(padded)
}

/// Returns whether a centre is a one-to-four byte alphanumeric code with only trailing zero
/// padding. Three-letter ARTCC codes such as `ZAU` therefore remain the distinct value `ZAU\0`.
pub fn is_valid_centre_code(centre: &[u8; 4]) -> bool {
    let mut saw_padding = false;
    let mut saw_code = false;
    for byte in centre {
        if *byte == 0 {
            saw_padding = true;
        } else if saw_padding || !byte.is_ascii_alphanumeric() {
            return false;
        } else {
            saw_code = true;
        }
    }
    saw_code
}

fn fixed_field<const N: usize>(text: &str) -> Result<[u8; N], InputError> {
    if text.len() != N || !text.is_ascii() {
        return Err(InputError::InvalidLabel);
    }
    let mut out = [0u8; N];
    for (slot, byte) in out.iter_mut().zip(text.bytes()) {
        *slot = byte;
    }
    Ok(out)
}

fn option_i32(text: &str) -> Result<Option<i32>, InputError> {
    if text == "-" {
        Ok(None)
    } else {
        parse_i32(text).map(Some)
    }
}

fn parse_source(text: &str) -> Result<SourceKind, InputError> {
    match text {
        "SURVEILLANCE" => Ok(SourceKind::Surveillance),
        "FLIGHT" => Ok(SourceKind::Flight),
        "ROUTE" => Ok(SourceKind::Route),
        "WEATHER" => Ok(SourceKind::Weather),
        "ADAPTATION" => Ok(SourceKind::Adaptation),
        _ => Err(InputError::UnknownSource),
    }
}

/// The lowest and highest altitude of a position report that is used, feet. A report outside them
/// keeps its position and has no altitude. The one place the bounds are written: the text parser,
/// the recorded-row adapter and the session's staging all read them here.
pub const ALTITUDE_MIN_FT: i32 = -2_000;
pub const ALTITUDE_MAX_FT: i32 = 100_000;

/// True if `altitude_ft` is within [`ALTITUDE_MIN_FT`]..=[`ALTITUDE_MAX_FT`].
pub fn altitude_in_bounds(altitude_ft: i32) -> bool {
    (ALTITUDE_MIN_FT..=ALTITUDE_MAX_FT).contains(&altitude_ft)
}

/// The largest vertical rate of a position report that is used, feet per minute, either way: the
/// bound the tracker's validation refuses a whole measurement over. A rate outside it is dropped and
/// the position and altitude are kept.
pub const VERTICAL_RATE_MAX_FPM: i32 = 30_000;

/// True if `rate_fpm` is within plus or minus [`VERTICAL_RATE_MAX_FPM`].
pub fn vertical_rate_in_bounds(rate_fpm: i32) -> bool {
    (-VERTICAL_RATE_MAX_FPM..=VERTICAL_RATE_MAX_FPM).contains(&rate_fpm)
}

fn valid_lat_lon(lat: i32, lon: i32) -> bool {
    (-900_000_000..=900_000_000).contains(&lat) && (-1_800_000_000..=1_800_000_000).contains(&lon)
}

fn parse_position(
    parts: &[&str],
    altitude_out_of_range: &mut bool,
) -> Result<EventKind, InputError> {
    let lat = parse_i32(part(parts, 9)?)?;
    let lon = parse_i32(part(parts, 10)?)?;
    let alt = option_i32(part(parts, 11)?)?;
    let east = parse_i32(part(parts, 12)?)?;
    let north = parse_i32(part(parts, 13)?)?;
    let vertical = option_i32(part(parts, 14)?)?;
    if !valid_lat_lon(lat, lon) {
        return Err(InputError::InvalidCoordinate);
    }
    // A number outside the bounds keeps the position: no altitude, and no vertical rate, which
    // pairs with it. Text that is not a number was refused above.
    let (alt, vertical) = match alt {
        Some(v) if !altitude_in_bounds(v) => {
            *altitude_out_of_range = true;
            (None, None)
        }
        _ => (alt, vertical),
    };
    // Optional trailing groups, in this order: `CALLSIGN <text>`, then `ACCURACY <pos mm> <vel mm/s
    // or -> <lag ms> <LOW|OK>`.
    let mut tail = parts.get(15..).unwrap_or(&[]);
    let mut track_callsign = None;
    if tail.first() == Some(&"CALLSIGN") {
        let value = part(tail, 1)?;
        if value.is_empty()
            || value.len() > 8
            || !value.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err(InputError::InvalidLabel);
        }
        let mut callsign = [0; 8];
        let bytes = value.as_bytes();
        callsign
            .get_mut(..bytes.len())
            .ok_or(InputError::InvalidLabel)?
            .copy_from_slice(bytes);
        track_callsign = Some(callsign);
        tail = tail.get(2..).unwrap_or(&[]);
    }
    let mut accuracy = PositionAccuracy::UNKNOWN;
    if tail.first() == Some(&"ACCURACY") {
        let group = tail.get(..5).ok_or(InputError::BadFieldCount)?;
        accuracy = parse_accuracy_group(group)?;
        tail = tail.get(5..).unwrap_or(&[]);
    }
    let mut squawk = None;
    if tail.first() == Some(&"SQUAWK") {
        squawk = Some(parse_squawk(part(tail, 1)?)?);
        tail = tail.get(2..).unwrap_or(&[]);
    }
    if tail.first() == Some(&"KIND") {
        // The source kind of the report; absent is direct ADS-B.
        accuracy.kind = parse_kind(part(tail, 1)?)?;
        tail = tail.get(2..).unwrap_or(&[]);
    }
    if !tail.is_empty() {
        return Err(InputError::BadFieldCount);
    }
    Ok(EventKind::Position {
        latitude_e7: lat,
        longitude_e7: lon,
        altitude_ft: alt,
        east_mmps: east,
        north_mmps: north,
        vertical_rate_fpm: vertical,
        track_callsign,
        accuracy,
        squawk,
    })
}

/// Parses the five tokens `ACCURACY <pos mm> <vel mm/s or -> <lag ms> <LOW|OK>`.
fn parse_accuracy_group(group: &[&str]) -> Result<PositionAccuracy, InputError> {
    let velocity = part(group, 2)?;
    let accuracy = PositionAccuracy {
        pos_sigma_mm: part(group, 1)?
            .parse()
            .map_err(|_| InputError::InvalidInteger)?,
        vel_sigma_mmps: if velocity == "-" {
            0
        } else {
            velocity.parse().map_err(|_| InputError::InvalidInteger)?
        },
        vel_lag_ms: part(group, 3)?
            .parse()
            .map_err(|_| InputError::InvalidInteger)?,
        has_velocity: velocity != "-",
        low_quality: match part(group, 4)? {
            "LOW" => true,
            "OK" => false,
            _ => return Err(InputError::InvalidInteger),
        },
        kind: ReportKind::Direct,
    };
    if !accuracy.is_valid() {
        return Err(InputError::InvalidInteger);
    }
    Ok(accuracy)
}

/// The text of a source kind in a position row (`KIND adsr`): the kind's own name.
pub fn kind_text(kind: ReportKind) -> &'static str {
    kind.name()
}

/// Parses the name of a source kind other than direct ADS-B (`adsb` is the default and is never
/// written, so it is refused here: one row, one spelling).
fn parse_kind(text: &str) -> Result<ReportKind, InputError> {
    ReportKind::ALL
        .iter()
        .copied()
        .find(|k| *k != ReportKind::Direct && kind_text(*k) == text)
        .ok_or(InputError::InvalidInteger)
}

/// The largest Mode 3/A code: four octal digits, `0o7777`.
pub const MAX_SQUAWK: u16 = 0o7777;

/// Parses exactly four octal digits into the 12-bit code; any other text is refused.
fn parse_squawk(text: &str) -> Result<u16, InputError> {
    if text.len() != 4 || !text.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) {
        return Err(InputError::InvalidInteger);
    }
    u16::from_str_radix(text, 8).map_err(|_| InputError::InvalidInteger)
}

/// The four octal digits of a code, `None` above [`MAX_SQUAWK`].
pub fn squawk_octal_text(code: u16) -> Option<String> {
    (code <= MAX_SQUAWK).then(|| format!("{code:04o}"))
}

fn parse_flight(parts: &[&str]) -> Result<EventKind, InputError> {
    let op = match part(parts, 9)? {
        "PLAN" if parts.len() == 12 => FlightOperation::SetPlan {
            plan_id: alphanumeric_field::<12>(part(parts, 10)?)?,
            status: part(parts, 11)?
                .parse()
                .map_err(|_| InputError::InvalidInteger)?,
        },
        "DEPART" if parts.len() == 10 => FlightOperation::Depart,
        "COMPLETE" if parts.len() == 10 => FlightOperation::Complete,
        "CANCEL" if parts.len() == 10 => FlightOperation::Cancel,
        "DROP" if parts.len() == 10 => FlightOperation::Drop,
        "ASSIGNED" if parts.len() == 11 => FlightOperation::AssignAltitude {
            altitude_ft: parse_i32(part(parts, 10)?)?,
        },
        "UNASSIGNED" if parts.len() == 10 => FlightOperation::ClearAssignedAltitude,
        "ASSIGNED_FORM" if parts.len() == 13 => FlightOperation::AssignAltitudeForm {
            form: match part(parts, 10)?.parse::<u8>() {
                Ok(
                    form @ (oa_flight::ALT_VFR_ON_TOP_PLUS
                    | oa_flight::ALT_VFR
                    | oa_flight::ALT_BLOCK),
                ) => form,
                _ => return Err(InputError::InvalidInteger),
            },
            a_ft: parse_i32(part(parts, 11)?)?,
            b_ft: parse_i32(part(parts, 12)?)?,
        },
        "NOT_CARRIED" if parts.len() == 11 => FlightOperation::AltitudeFormNotCarried {
            interim: match part(parts, 10)? {
                "ASSIGNED" => false,
                "INTERIM" => true,
                _ => return Err(InputError::InvalidOperation),
            },
        },
        "INTERIM" if parts.len() == 11 => FlightOperation::SetInterimAltitude {
            altitude_ft: option_i32(part(parts, 10)?)?,
        },
        "OWNER" if parts.len() == 11 => FlightOperation::SetOwner {
            unit: field::<8>(part(parts, 10)?)?,
        },
        "OWNER_PARTS" if parts.len() == 12 => FlightOperation::SetOwnerParts {
            unit_code: unit_code_field(part(parts, 10)?)?,
            sector_code: match part(parts, 11)? {
                "-" => [0; 4],
                text => alphanumeric_field::<4>(text)?,
            },
        },
        "OWNER_FEED" if parts.len() == 12 => FlightOperation::SetOwnerFromFeed {
            unit_code: unit_code_field(part(parts, 10)?)?,
            sector_code: match part(parts, 11)? {
                "-" => [0; 4],
                text => alphanumeric_field::<4>(text)?,
            },
        },
        "ADDRESS" if parts.len() == 10 => FlightOperation::SetAddress,
        "LIVE" if parts.len() == 10 => FlightOperation::Live,
        "TYPE" if parts.len() == 11 => FlightOperation::SetAircraftType {
            code: field::<4>(part(parts, 10)?)?,
        },
        "BEACON" if parts.len() == 11 => FlightOperation::SetBeacon {
            code: parse_squawk(part(parts, 10)?)?,
        },
        "DOUBT" if parts.len() == 11 => FlightOperation::SetDoubt {
            mask: match part(parts, 10)?.parse::<u8>() {
                Ok(mask) if mask != 0 && mask & !oa_flight::DOUBT_ALL == 0 => mask,
                _ => return Err(InputError::InvalidInteger),
            },
        },
        "IDENTITY" if parts.len() == 13 => FlightOperation::SetIdentity {
            callsign: field::<8>(part(parts, 10)?)?,
            departure: field::<12>(part(parts, 11)?)?,
            arrival: field::<12>(part(parts, 12)?)?,
        },
        "IDENTITY_PARTIAL" if parts.len() == 13 => {
            let callsign = optional_field::<8>(part(parts, 10)?)?;
            let departure = optional_field::<12>(part(parts, 11)?)?;
            let arrival = optional_field::<12>(part(parts, 12)?)?;
            if callsign == [0; 8] && departure == [0; 12] && arrival == [0; 12] {
                return Err(InputError::InvalidOperation);
            }
            FlightOperation::SetIdentity {
                callsign,
                departure,
                arrival,
            }
        }
        "HO_OFFER" if parts.len() == 11 => FlightOperation::Handoff {
            operation: HandoffOperation::Offer,
            unit: field::<8>(part(parts, 10)?)?,
        },
        "HO_UPDATE" if parts.len() == 11 => FlightOperation::Handoff {
            operation: HandoffOperation::Update,
            unit: field::<8>(part(parts, 10)?)?,
        },
        "HO_ACCEPT" if parts.len() == 11 => FlightOperation::Handoff {
            operation: HandoffOperation::Accept,
            unit: field::<8>(part(parts, 10)?)?,
        },
        "HO_TAKE" if parts.len() == 11 => FlightOperation::Handoff {
            operation: HandoffOperation::Take,
            unit: field::<8>(part(parts, 10)?)?,
        },
        "HO_RETRACT" if parts.len() == 11 => FlightOperation::Handoff {
            operation: HandoffOperation::Retract,
            unit: match part(parts, 10)? {
                "-" => [0; 8],
                text => field::<8>(text)?,
            },
        },
        "HO_FAIL" if parts.len() == 11 => FlightOperation::Handoff {
            operation: HandoffOperation::Fail,
            unit: field::<8>(part(parts, 10)?)?,
        },
        _ => return Err(InputError::InvalidOperation),
    };
    Ok(EventKind::Flight(op))
}

fn parse_route(parts: &[&str]) -> Result<EventKind, InputError> {
    let plan_id = fixed_field::<12>(part(parts, 9)?)?;
    let meter_fix = field::<MAX_LABEL_BYTES>(part(parts, 10)?)?;
    let mut fixes = [RouteFixInput {
        name: [0; 8],
        region: [0; 4],
        latitude_e7: 0,
        longitude_e7: 0,
    }; MAX_ROUTE_FIXES];
    let mut count = 0usize;
    for encoded in part(parts, 11)?.split(';') {
        if count >= MAX_ROUTE_FIXES {
            return Err(InputError::TooManyFixes);
        }
        let mut fields = encoded.split(',');
        let name = field::<8>(fields.next().ok_or(InputError::InvalidLabel)?)?;
        let region = fixed_field::<4>(fields.next().ok_or(InputError::InvalidCentre)?)?;
        let lat = parse_i32(fields.next().ok_or(InputError::InvalidCoordinate)?)?;
        let lon = parse_i32(fields.next().ok_or(InputError::InvalidCoordinate)?)?;
        if fields.next().is_some() || !valid_lat_lon(lat, lon) {
            return Err(InputError::InvalidCoordinate);
        }
        let Some(slot) = fixes.get_mut(count) else {
            return Err(InputError::TooManyFixes);
        };
        *slot = RouteFixInput {
            name,
            region,
            latitude_e7: lat,
            longitude_e7: lon,
        };
        count += 1;
    }
    if count == 0 {
        return Err(InputError::InvalidLabel);
    }
    let fix_count = u8::try_from(count).map_err(|_| InputError::TooManyFixes)?;
    Ok(EventKind::Route {
        plan_id,
        meter_fix,
        fix_count,
        fixes,
    })
}

/// A filed route row: the plan id and the meter fix (`-` for none), the text, and optionally the
/// requested altitude in feet (`-` or absent for none).
fn parse_filed_route(
    parts: &[&str],
    texts: Option<&mut RouteTexts>,
) -> Result<EventKind, InputError> {
    let plan_id = match part(parts, 9)? {
        "-" => [0; 12],
        text => fixed_field::<12>(text)?,
    };
    let meter_fix = optional_field::<MAX_LABEL_BYTES>(part(parts, 10)?)?;
    let requested_altitude_ft = match parts.get(12) {
        None | Some(&"-") => NO_REQUESTED_ALTITUDE,
        Some(text) => parse_i32(text)?,
    };
    let route = part(parts, 11)?;
    if route.is_empty() || !route.is_ascii() || route.len() > MAX_FILED_ROUTE_BYTES {
        return Err(InputError::InvalidLabel);
    }
    let text = keep_text(route, texts)?;
    Ok(EventKind::FiledRoute {
        plan_id,
        meter_fix,
        text,
        requested_altitude_ft,
    })
}

/// Puts a row's text in `texts` and returns its place; with no store the text is not kept and the
/// reference names none ([`RouteTextRef::UNATTACHED`]).
fn keep_text(text: &str, texts: Option<&mut RouteTexts>) -> Result<RouteTextRef, InputError> {
    match texts {
        Some(store) => store.push(text.as_bytes()),
        None => Ok(RouteTextRef::unattached(
            u16::try_from(text.len()).map_err(|_| InputError::InvalidLabel)?,
        )),
    }
}

fn parse_event_kind(
    kind_name: &str,
    parts: &[&str],
    altitude_out_of_range: &mut bool,
    texts: Option<&mut RouteTexts>,
) -> Result<EventKind, InputError> {
    let kind = match kind_name {
        "POS" if matches!(parts.len(), 15 | 17 | 19 | 20 | 22 | 24 | 26) => {
            parse_position(parts, altitude_out_of_range)?
        }
        "GROUND" if parts.len() == 9 => EventKind::Ground,
        "GROUND_UNKNOWN" if parts.len() == 9 => EventKind::GroundUnknown,
        "EMERGENCY" if parts.len() == 10 => {
            let status = u8::try_from(parse_u64(part(parts, 9)?)?)
                .map_err(|_| InputError::InvalidOperation)?;
            if status > MAX_EMERGENCY_STATUS {
                return Err(InputError::InvalidOperation);
            }
            EventKind::EmergencyStatus { status }
        }
        "FLIGHT" => parse_flight(parts)?,
        "COMMAND" if parts.len() == 14 || parts.len() == 15 => {
            use oa_display::interaction::Intent;
            let name = part(parts, 13)?;
            let intent = match (name, parts.len()) {
                ("ASSIGNED", 15) => Intent::SetAssignedAltitude(parse_i32(part(parts, 14)?)?),
                ("UNASSIGNED", 14) => Intent::ClearAssignedAltitude,
                ("INTERIM", 15) => Intent::SetInterimAltitude(parse_i32(part(parts, 14)?)?),
                ("CLEAR_INTERIM", 14) => Intent::ClearInterimAltitude,
                ("UNDO", 14) => Intent::UndoLast,
                ("HO_OFFER", 15) => Intent::OfferHandoff(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("HO_ACCEPT", 15) => Intent::AcceptHandoff(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("HO_TAKE", 15) => Intent::TakeHandoff(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("HO_CANCEL", 15) => Intent::CancelHandoff(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("PO_REQUEST", 15) => Intent::RequestPointOut(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("PO_APPROVE", 15) => Intent::ApprovePointOut(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("PO_REFUSE", 15) => Intent::RefusePointOut(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                ("PO_CANCEL", 15) => Intent::CancelPointOut(
                    part(parts, 14)?
                        .parse()
                        .map_err(|_| InputError::InvalidInteger)?,
                ),
                _ => return Err(InputError::InvalidOperation),
            };
            EventKind::Operator(OperatorCommand {
                plan_id: fixed_field::<12>(part(parts, 9)?)?,
                target_generation: part(parts, 10)?
                    .parse()
                    .map_err(|_| InputError::InvalidInteger)?,
                view_sequence: part(parts, 11)?
                    .parse()
                    .map_err(|_| InputError::InvalidInteger)?,
                actor_unit: part(parts, 12)?
                    .parse()
                    .map_err(|_| InputError::InvalidInteger)?,
                intent,
            })
        }
        "ROUTE" if parts.len() == 12 => parse_route(parts)?,
        "FILED_ROUTE" if parts.len() == 12 || parts.len() == 13 => parse_filed_route(parts, texts)?,
        "CURSOR" if parts.len() == 12 => {
            let hex = part(parts, 10)?;
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(InputError::InvalidHex);
            }
            let mut route_payload_sha256 = [0; 32];
            for (slot, pair) in route_payload_sha256
                .iter_mut()
                .zip(hex.as_bytes().chunks_exact(2))
            {
                let value = std::str::from_utf8(pair).map_err(|_| InputError::InvalidHex)?;
                *slot = u8::from_str_radix(value, 16).map_err(|_| InputError::InvalidHex)?;
            }
            let value = part(parts, 11)?;
            // The fix is validated as a bounded label before it is kept.
            field::<MAX_FILED_ROUTE_BYTES>(value)?;
            EventKind::ActiveCursor {
                plan_id: fixed_field::<12>(part(parts, 9)?)?,
                route_payload_sha256,
                fix: keep_text(value, texts)?,
            }
        }
        "FEED" if parts.len() == 11 => {
            let available = match part(parts, 9)? {
                "UP" => true,
                "DOWN" => false,
                _ => return Err(InputError::InvalidFeedState),
            };
            let reason = part(parts, 10)?
                .parse()
                .map_err(|_| InputError::InvalidInteger)?;
            EventKind::FeedState { available, reason }
        }
        _ => return Err(InputError::BadFieldCount),
    };
    Ok(kind)
}

/// Parses one protocol event. The caller checks line length before calling this function.
///
/// Position rows have 15 legacy fields, or more with the optional groups below (17 and 19 with one
/// or two of CALLSIGN and SQUAWK, 20, 22 and 24 with ACCURACY); the event type selects the remaining fields:
/// `v1<TAB>receipt_ns<TAB>source_ns<TAB>sequence<TAB>source<TAB>gufi_hex<TAB>address_hex<TAB>centre<TAB>kind...`.
/// Position rows append `lat<TAB>lon<TAB>alt-or--<TAB>east-mmps<TAB>north-mmps<TAB>vertical-rate-or--`, then optionally `CALLSIGN<TAB>value`,
/// then `ACCURACY<TAB>pos<TAB>vel<TAB>lag<TAB>LOW|OK`, then `SQUAWK<TAB>four-octal-digits` (each group optional, in that order);
/// `GROUND` and `GROUND_UNKNOWN` rows carry no payload after the kind token;
/// flight and route payloads use the field counts checked below. Recorded rows may append
/// `RAWRECEIPT<TAB>ns` to preserve an exact source receipt distinct from the issue cutoff.
pub fn parse_event_line(line: &str) -> Result<NormalizedEvent, InputError> {
    parse_event_line_counted(line).map(|(event, _)| event)
}

/// [`parse_event_line`], keeping the text of a filed-route or active-cursor row in `texts`: the
/// event's reference names it there. [`parse_event_line`] keeps none, so the event it makes of such
/// a row is refused by the session until its text is attached.
pub fn parse_event_line_into(
    line: &str,
    texts: &mut RouteTexts,
) -> Result<NormalizedEvent, InputError> {
    parse_event_line_counted_into(line, Some(texts)).map(|(event, _)| event)
}

/// The line [`recording_bytes`] puts where a line that is not UTF-8 stood. It is one NUL byte,
/// so the text is never longer than the bytes; no row parses from it.
pub const NON_UTF8_ROW: &str = "\0";

/// The start of the line only the training simulator writes in a recording (OA-TRN-008).
const SIMULATED_LINE: &[u8] = b"SIMULATED";

/// Whether the recording `bytes` says the simulator wrote any of it: some line of it begins
/// `SIMULATED`. The simulator puts `SIMULATED<TAB>1` second; every line is looked at, so that a
/// copy with other line ends, or one with simulated rows appended to a live recording, is not taken
/// as live.
pub fn recording_is_simulated(bytes: &[u8]) -> bool {
    bytes
        .split(|b| *b == b'\n')
        .any(|line| line.starts_with(SIMULATED_LINE))
}

/// The recording holds a line the simulator wrote, so no row of it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimulatedRecording;

/// The one step every reader of a recording takes from its bytes to its rows (OA-TRN-008): a
/// recording with a `SIMULATED` line anywhere is refused whole, before any row, and otherwise the
/// bytes are given with every line that is not valid UTF-8 replaced (see `set_aside_non_utf8`).
pub fn recording_bytes(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>, SimulatedRecording> {
    if recording_is_simulated(bytes) {
        return Err(SimulatedRecording);
    }
    Ok(set_aside_non_utf8(bytes))
}

/// The input's bytes with every line that is not valid UTF-8 replaced by [`NON_UTF8_ROW`], so the
/// reader sets it aside by its line number like any row that does not parse. The other lines, the
/// line breaks and the line numbers are unchanged; input that is all valid UTF-8 is returned as
/// it is.
fn set_aside_non_utf8(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if core::str::from_utf8(bytes).is_ok() {
        return std::borrow::Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    for (index, line) in bytes.split(|&byte| byte == b'\n').enumerate() {
        if index > 0 {
            out.push(b'\n');
        }
        if core::str::from_utf8(line).is_ok() {
            out.extend_from_slice(line);
        } else {
            out.extend_from_slice(NON_UTF8_ROW.as_bytes());
        }
    }
    std::borrow::Cow::Owned(out)
}

/// The 1-based line of the file that holds the first byte that is not UTF-8, from the error
/// `from_utf8` gave for `bytes`. A reader that refuses a whole file names this line.
pub fn utf8_error_line(bytes: &[u8], error: &core::str::Utf8Error) -> usize {
    let valid = bytes.get(..error.valid_up_to()).unwrap_or(bytes);
    valid
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
        .saturating_add(1)
}

/// The most fields a row is read into the stack with; the longest row any kind accepts has 24 and
/// the two optional trailers add 4.
const MAX_STACK_FIELDS: usize = 32;

/// The tab-separated fields of `line` put into `stack`, and how many: `None` when there are more
/// than the stack holds.
fn fields_on_stack<'a>(line: &'a str, stack: &mut [&'a str; MAX_STACK_FIELDS]) -> Option<usize> {
    let mut count = 0usize;
    for field in line.split('\t') {
        *stack.get_mut(count)? = field;
        count += 1;
    }
    Some(count)
}

/// As [`parse_event_line`], and whether the row was a position whose altitude was outside the
/// bounds and was dropped (the position is kept): the caller counts it as `altitude_out_of_range`.
pub fn parse_event_line_counted(line: &str) -> Result<(NormalizedEvent, bool), InputError> {
    parse_event_line_counted_into(line, None)
}

/// [`parse_event_line_counted`] with the store the row's text goes in, if any.
pub fn parse_event_line_counted_into(
    line: &str,
    texts: Option<&mut RouteTexts>,
) -> Result<(NormalizedEvent, bool), InputError> {
    if line == NON_UTF8_ROW {
        return Err(InputError::NotUtf8);
    }
    if line.len() > MAX_EVENT_LINE_BYTES {
        return Err(InputError::RowTooLong);
    }
    // The fields sit in a stack array, so a row is read without allocating; a row of more fields
    // than the array holds (every kind refuses it by its count) is read from a vector.
    let mut stack = [""; MAX_STACK_FIELDS];
    let spill: Vec<&str>;
    let mut parts: &[&str] = match fields_on_stack(line, &mut stack) {
        Some(count) => stack.get(..count).unwrap_or(&[]),
        None => {
            spill = line.split('\t').collect();
            &spill
        }
    };
    let source_message_id =
        if parts.len() >= 2 && parts.get(parts.len() - 2).copied() == Some("SRCMSG") {
            let value = parts.last().copied().ok_or(InputError::BadFieldCount)?;
            let id = parse_u64(value)?;
            parts = parts.get(..parts.len() - 2).unwrap_or(&[]);
            Some(id)
        } else {
            None
        };
    let raw_input_receipt_ns =
        if parts.len() >= 2 && parts.get(parts.len() - 2).copied() == Some("RAWRECEIPT") {
            let value = Some(parse_i64(
                parts.last().copied().ok_or(InputError::BadFieldCount)?,
            )?);
            parts = parts.get(..parts.len() - 2).unwrap_or(&[]);
            value
        } else {
            None
        };
    if parts.len() < 9 {
        return Err(InputError::BadFieldCount);
    }
    if part(parts, 0)? != "v1" {
        return Err(InputError::BadVersion);
    }
    let receipt_ns = parse_i64(part(parts, 1)?)?;
    let source_ns = parse_i64(part(parts, 2)?)?;
    let input_receipt_ns = raw_input_receipt_ns.unwrap_or(receipt_ns);
    // The time envelope is checked before parsing identity or body payload, including malformed
    // rows. Renaming a sealed input to a neutral path cannot bypass the timed-row guard.
    if oa_sealed::in_sealed_window(source_ns)
        || oa_sealed::in_sealed_window(receipt_ns)
        || oa_sealed::in_sealed_window(input_receipt_ns)
    {
        return Err(InputError::SealedTimestamp);
    }
    let sequence = parse_u64(part(parts, 3)?)?;
    if source_message_id.is_some_and(|message_id| message_id > sequence) {
        return Err(InputError::InvalidOperation);
    }
    let source = parse_source(part(parts, 4)?)?;
    let flight_gufi = parse_hex_u128(part(parts, 5)?)?;
    let aircraft_address = parse_hex_u32(part(parts, 6)?)?;
    let kind_name = part(parts, 8)?;
    let centre_text = part(parts, 7)?;
    let centre = alphanumeric_field::<4>(centre_text)?;
    // ADS-B carries an aircraft address, not a GUFI. Preserve explicit absence instead of
    // requiring a normalizer to manufacture a flight identity for raw surveillance.
    if flight_gufi == 0
        && !matches!(
            kind_name,
            "POS" | "GROUND" | "GROUND_UNKNOWN" | "EMERGENCY" | "FEED"
        )
    {
        return Err(InputError::EmptyIdentity);
    }
    if matches!(kind_name, "GROUND" | "GROUND_UNKNOWN" | "EMERGENCY") && flight_gufi != 0 {
        return Err(InputError::EmptyIdentity);
    }
    let address_required = matches!(
        kind_name,
        "POS" | "GROUND" | "GROUND_UNKNOWN" | "EMERGENCY" | "COMMAND" | "ROUTE" | "CURSOR"
    ) || (kind_name == "FLIGHT" && part(parts, 9)? == "ADDRESS");
    if aircraft_address == 0 && address_required {
        return Err(InputError::EmptyIdentity);
    }
    if aircraft_address > 0x01ff_ffff {
        return Err(InputError::AddressOutOfRange);
    }
    if receipt_ns < 0 || input_receipt_ns < 0 || source_ns < 0 {
        return Err(InputError::InvalidInteger);
    }
    if input_receipt_ns > receipt_ns {
        return Err(InputError::SourceAfterReceipt);
    }
    if source_ns > input_receipt_ns {
        return Err(InputError::SourceAfterReceipt);
    }
    let expected_source = match kind_name {
        "POS" | "GROUND" | "GROUND_UNKNOWN" | "EMERGENCY" => Some(SourceKind::Surveillance),
        "FLIGHT" | "COMMAND" => Some(SourceKind::Flight),
        "ROUTE" | "FILED_ROUTE" | "CURSOR" => Some(SourceKind::Route),
        _ => None,
    };
    if expected_source.is_some_and(|expected| expected != source) {
        return Err(InputError::SourceEventMismatch);
    }
    if source_message_id.is_some() && (source != SourceKind::Flight || kind_name != "FLIGHT") {
        return Err(InputError::InvalidOperation);
    }
    let mut altitude_out_of_range = false;
    let kind = parse_event_kind(kind_name, parts, &mut altitude_out_of_range, texts)?;
    let event = NormalizedEvent {
        input_receipt_ns,
        receipt_ns,
        source_ns,
        sequence,
        source_message_id,
        source,
        identity: Identity {
            flight_gufi,
            aircraft_address,
        },
        centre,
        kind,
    };
    Ok((event, altitude_out_of_range))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{
        altitude_in_bounds, is_valid_centre_code, parse_event_line, parse_event_line_counted,
        set_aside_non_utf8, utf8_error_line, vertical_rate_in_bounds, InputError, ALTITUDE_MAX_FT,
        ALTITUDE_MIN_FT, NON_UTF8_ROW, VERTICAL_RATE_MAX_FPM,
    };
    use crate::recordings::serialize_recorded_events;

    // The event is the size of its largest other variant, not of a route text: the 16-fix `Route`
    // is the largest, at 448 bytes with its header, and a text of up to 1,024 bytes sits in the
    // batch's store. A test that fails here means a variant grew the event, which every batch of
    // every cutoff pays for (it was 1,168 bytes when the text sat in the event).
    // REQ: OA-REG-005
    #[test]
    fn an_event_stays_at_its_size_whatever_the_length_of_a_route_text() {
        assert_eq!(std::mem::size_of::<super::NormalizedEvent>(), 448);
        assert_eq!(std::mem::size_of::<super::RouteTextRef>(), 8);
    }

    // The store keeps each text once, at the place its reference names, refuses a text over the
    // row bound, and keeps its capacity when it is cleared (the allocation check's steady state).
    // REQ: OA-REG-005
    #[test]
    fn the_route_text_store_keeps_texts_by_reference_and_keeps_its_capacity_when_cleared() {
        use super::{RouteTextRef, RouteTexts, MAX_FILED_ROUTE_BYTES, MAX_ROUTE_TEXT_BYTES};
        let mut texts = RouteTexts::new();
        assert_eq!(texts.capacity(), 0);
        let first = texts.push(b"DCT ABC").unwrap();
        let second = texts.push(b"DEF").unwrap();
        assert_eq!((first.at, first.len, second.at, second.len), (0, 7, 7, 3));
        assert_eq!(texts.get(first), Some(&b"DCT ABC"[..]));
        assert_eq!(texts.get(second), Some(&b"DEF"[..]));
        // A reference past the end, or one that names no kept text, gives none.
        assert_eq!(texts.get(RouteTextRef { at: 9, len: 2 }), None);
        assert_eq!(texts.get(RouteTextRef::unattached(3)), None);
        // The bound is inclusive: a text of exactly the row bound is kept, one byte more is not.
        let mut bound = RouteTexts::new();
        assert!(bound.push(&[b'X'; MAX_FILED_ROUTE_BYTES]).is_ok());
        assert_eq!(
            bound.push(&[b'X'; MAX_FILED_ROUTE_BYTES + 1]),
            Err(InputError::InvalidLabel)
        );
        // The whole store is bounded too: the largest receipt group of the longest texts fits,
        // one text more does not.
        let mut full = RouteTexts::new();
        for _ in 0..MAX_ROUTE_TEXT_BYTES / MAX_FILED_ROUTE_BYTES {
            full.push(&[b'X'; MAX_FILED_ROUTE_BYTES]).unwrap();
        }
        assert_eq!(full.len(), MAX_ROUTE_TEXT_BYTES);
        assert_eq!(full.push(b"X"), Err(InputError::InvalidLabel));
        let held = texts.capacity();
        assert!(held >= 10);
        texts.clear();
        assert!(texts.is_empty());
        assert_eq!(texts.capacity(), held);
        assert_eq!(texts.get(first), None);
    }

    // A filed-route row parsed with a store keeps its text there and the event refers to it;
    // parsed without one the event names no text. Both read the same fields.
    // REQ: OA-REG-005
    #[test]
    fn a_filed_route_row_is_parsed_into_the_store_or_unattached() {
        use super::{parse_event_line_into, RouteTextRef, RouteTexts};
        let row = "v1\t1000000000\t900000000\t1\tROUTE\t00000000000000000000000000000385\t000000\tZAU1\tFILED_ROUTE\tPLAN90100001\tDEST01\tKAAA..FIXA..KBBB\t35000";
        let mut texts = RouteTexts::new();
        let kept = parse_event_line_into(row, &mut texts).unwrap();
        let super::EventKind::FiledRoute {
            text,
            requested_altitude_ft,
            ..
        } = kept.kind
        else {
            panic!("a filed route");
        };
        assert_eq!(texts.get(text), Some(&b"KAAA..FIXA..KBBB"[..]));
        assert_eq!(requested_altitude_ft, 35_000);
        let plain = parse_event_line(row).unwrap();
        let super::EventKind::FiledRoute { text: bare, .. } = plain.kind else {
            panic!("a filed route");
        };
        assert_eq!(bare, RouteTextRef::unattached(16));
        assert_eq!(texts.get(bare), None);
        // A cursor row keeps its fix the same way.
        let cursor = "v1\t1000000000\t900000000\t2\tROUTE\t00000000000000000000000000000385\tABC123\tZAU1\tCURSOR\tPLAN90100001\t0000000000000000000000000000000000000000000000000000000000000000\tFIX:FIXA";
        let event = parse_event_line_into(cursor, &mut texts).unwrap();
        let super::EventKind::ActiveCursor { fix, .. } = event.kind else {
            panic!("a cursor");
        };
        assert_eq!(texts.get(fix), Some(&b"FIX:FIXA"[..]));
    }

    // A ROUTE row has 12 fields and a FILED_ROUTE row 12 or 13 (the last the requested altitude);
    // a row with a field more or less is refused whatever the kind says, not read as far as it goes.
    // Mutations killed: the field-count guards of both kinds.
    // REQ: OA-REG-005
    #[test]
    fn a_route_row_and_a_filed_route_row_are_read_only_at_their_field_counts() {
        let head =
            "v1\t1000000000\t900000000\t1\tROUTE\t00000000000000000000000000000385\t000000\tZAU1\t";
        let route = format!(
            "{}ROUTE\tPLAN90100001\tDEST01\tFIXA,KZAU,410000000,-870000000",
            head.replace("000000\tZAU1", "ABC123\tZAU1")
        );
        let filed = format!("{head}FILED_ROUTE\tPLAN90100001\tDEST01\tKAAA..FIXA..KBBB");
        assert!(parse_event_line(&route).is_ok());
        assert!(parse_event_line(&format!("{route}\textra")).is_err());
        assert!(parse_event_line(&route[..route.rfind('\t').unwrap()]).is_err());
        assert!(parse_event_line(&filed).is_ok());
        assert!(parse_event_line(&format!("{filed}\t35000")).is_ok());
        assert!(parse_event_line(&format!("{filed}\t35000\textra")).is_err());
        assert!(parse_event_line(&filed[..filed.rfind('\t').unwrap()]).is_err());
    }

    fn position_line(altitude: &str) -> String {
        format!(
            "v1\t2000000000\t1000000000\t1\tSURVEILLANCE\t0\tabcdef\tZAU1\tPOS\t410000000\t-870000000\t{altitude}\t123\t-456\t500"
        )
    }

    // A row is read from the stack array up to 32 fields and from a vector past it, with the same
    // result either way: a long row is refused as a row of 25 fields is, and the valid row is the
    // one it was. Mutation killed: the array bound off by one dropping the 32nd field.
    // REQ: OA-REG-081
    #[test]
    fn a_row_past_the_stack_fields_is_read_as_before_and_is_refused_by_its_count() {
        let valid = position_line("35000");
        assert!(parse_event_line(&valid).is_ok());
        for extra in [24usize, 31, 32, 33, 60] {
            let long = format!("{valid}{}", "\t1".repeat(extra));
            assert_eq!(
                parse_event_line(&long).unwrap_err(),
                parse_event_line(&format!("{valid}\t1\t1\t1\t1\t1\t1\t1\t1\t1\t1\t1\t1"))
                    .unwrap_err(),
                "{extra} extra fields"
            );
        }
        // A trailer on a position is refused by its kind, with the fields counted past it.
        let trailer = format!("{valid}\tSRCMSG\t1");
        assert_eq!(
            parse_event_line(&trailer).unwrap_err(),
            InputError::InvalidOperation
        );
    }

    // Each point-out operation reads its unit as the intent of that name and no other, with the
    // actor, plan, generation and view sequence it carried, and a non-integer unit is refused.
    // Mutation killed: any one of the four match arms deleted.
    // REQ: OA-REG-096
    #[test]
    fn each_point_out_command_reads_as_its_own_intent() {
        use oa_display::interaction::Intent;
        let row = |operation: &str, unit: &str| {
            format!(
                "v1\t3000000000\t3000000000\t10\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tCOMMAND\tPLAN00000001\t7\t9\t2\t{operation}\t{unit}"
            )
        };
        for (operation, expect) in [
            ("PO_REQUEST", Intent::RequestPointOut(1)),
            ("PO_APPROVE", Intent::ApprovePointOut(1)),
            ("PO_REFUSE", Intent::RefusePointOut(1)),
            ("PO_CANCEL", Intent::CancelPointOut(1)),
        ] {
            let event = parse_event_line(&row(operation, "1")).unwrap();
            let super::EventKind::Operator(command) = event.kind else {
                panic!("{operation} is an operator command");
            };
            assert_eq!(command.intent, expect, "{operation}");
            assert_eq!(command.plan_id, *b"PLAN00000001", "{operation}");
            assert_eq!(command.target_generation, 7, "{operation}");
            assert_eq!(command.view_sequence, 9, "{operation}");
            assert_eq!(command.actor_unit, 2, "{operation}");
            assert_eq!(
                parse_event_line(&row(operation, "x")).unwrap_err(),
                InputError::InvalidInteger,
                "{operation}"
            );
        }
    }

    // The ADDRESS flight operation needs an aircraft address and the other flight operations do
    // not. Mutation killed: the operation compared as not ADDRESS.
    // REQ: OA-REG-081
    #[test]
    fn only_the_address_flight_operation_requires_an_address() {
        let row = |address: &str, operation: &str| {
            format!(
                "v1\t2000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\t{address}\tZAU\tFLIGHT\t{operation}"
            )
        };
        assert_eq!(
            parse_event_line(&row("000000", "ADDRESS")).unwrap_err(),
            InputError::EmptyIdentity
        );
        assert!(parse_event_line(&row("abcdef", "ADDRESS")).is_ok());
        assert!(parse_event_line(&row("000000", "DEPART")).is_ok());
    }

    // The stack holds 32 fields exactly: 1, 31 and 32 fields are on it, in order, and 33 are not.
    // Mutation killed: the bound compared the wrong way or off by one.
    // REQ: OA-REG-081
    #[test]
    fn the_stack_holds_exactly_the_most_fields_and_no_more() {
        let row = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join("\t");
        for n in [1usize, 2, 31, 32] {
            let line = row(n);
            let mut stack = [""; super::MAX_STACK_FIELDS];
            assert_eq!(super::fields_on_stack(&line, &mut stack), Some(n));
            assert_eq!(
                stack.get(n - 1).copied(),
                Some((n - 1).to_string().as_str())
            );
            assert_eq!(stack.first().copied(), Some("0"));
        }
        let line = row(33);
        let mut stack = [""; super::MAX_STACK_FIELDS];
        assert_eq!(super::fields_on_stack(&line, &mut stack), None);
    }

    // REQ: OA-REG-072
    #[test]
    fn the_line_a_refusal_names_is_the_first_one_with_a_byte_that_is_not_utf8() {
        let line = |bytes: &[u8]| {
            let error = core::str::from_utf8(bytes).unwrap_err();
            utf8_error_line(bytes, &error)
        };
        assert_eq!(line(b"\xFF"), 1);
        assert_eq!(line(b"a\xFF"), 1);
        assert_eq!(line(b"a\n\xFF"), 2);
        assert_eq!(line(b"a\nb\n\xC0\xAF\n\xFF\n"), 3);
        assert_eq!(line(b"\n\n\n\n\xE2\x82"), 5);
        // Valid multi-byte text before it does not move the count.
        assert_eq!(
            line(
                "\u{e9}\n\u{20ac}\n"
                    .as_bytes()
                    .iter()
                    .chain(b"\xFF")
                    .copied()
                    .collect::<Vec<u8>>()
                    .as_slice()
            ),
            3
        );
    }

    // REQ: OA-REG-072
    #[test]
    fn a_line_that_is_not_utf8_is_replaced_alone_and_keeps_its_line_number() {
        // Input that is all UTF-8 is returned as it is.
        let clean = b"a\r\nb\n\nc";
        assert!(matches!(
            set_aside_non_utf8(clean),
            std::borrow::Cow::Borrowed(same) if same == clean
        ));
        let bad = |text: &[u8]| set_aside_non_utf8(text).into_owned();
        // First, middle and last; the bytes between the replaced lines are untouched.
        assert_eq!(bad(b"\xFF\nb\nc\n"), b"\0\nb\nc\n");
        assert_eq!(bad(b"a\nb\xFFb\nc\n"), b"a\n\0\nc\n");
        assert_eq!(bad(b"a\nb\nc\x80"), b"a\nb\n\0");
        // An invalid byte at the end of a line and a sequence cut short by the line break.
        assert_eq!(bad(b"abc\xFF\nd\n"), b"\0\nd\n");
        assert_eq!(bad(b"abc\xE2\x82\nd\n"), b"\0\nd\n");
        // A line break of CRLF: the whole line goes, and the lines around it keep theirs.
        assert_eq!(bad(b"a\r\n\xFF\r\nc\r\n"), b"a\r\n\0\nc\r\n");
        // Over-long encodings of a slash and of a NUL.
        assert_eq!(bad(b"a\nx\xC0\xAFy\nc\xC0\x80\n"), b"a\n\0\n\0\n");
        // A blank line and an empty last line stay, so the count of lines is unchanged.
        assert_eq!(bad(b"\n\xFF\n\n"), b"\n\0\n\n");
        // Never longer than the bytes it came from.
        assert!(bad(b"\xFF").len() <= 1);
        assert_eq!(
            parse_event_line(NON_UTF8_ROW).unwrap_err(),
            InputError::NotUtf8
        );
        assert_eq!(
            parse_event_line_counted(NON_UTF8_ROW).unwrap_err(),
            InputError::NotUtf8
        );
        assert_eq!(
            parse_event_line("\0\0").unwrap_err(),
            InputError::BadFieldCount
        );
    }

    // REQ: OA-REG-027
    #[test]
    fn the_vertical_rate_bound_is_30000_either_way_inclusive() {
        assert_eq!(VERTICAL_RATE_MAX_FPM, 30_000);
        assert!(vertical_rate_in_bounds(30_000));
        assert!(vertical_rate_in_bounds(-30_000));
        assert!(vertical_rate_in_bounds(0));
        assert!(!vertical_rate_in_bounds(30_001));
        assert!(!vertical_rate_in_bounds(-30_001));
        assert!(!vertical_rate_in_bounds(128_456));
        assert!(!vertical_rate_in_bounds(i32::MIN));
    }

    // REQ: OA-REG-027
    #[test]
    fn the_shared_altitude_bounds_are_minus_2000_to_100000_inclusive() {
        // The bounds are -2,000 and 100,000 ft: each end is in, 1 ft outside is out.
        assert_eq!((ALTITUDE_MIN_FT, ALTITUDE_MAX_FT), (-2_000, 100_000));
        assert!(!altitude_in_bounds(-2_001));
        assert!(altitude_in_bounds(-2_000));
        assert!(altitude_in_bounds(100_000));
        assert!(!altitude_in_bounds(100_001));
    }

    // REQ: OA-REG-027
    #[test]
    fn a_parsed_altitude_outside_the_bounds_keeps_the_position_and_drops_altitude_and_rate() {
        // In bounds (-2,000 and 100,000) the altitude and the rate 500 stay and nothing is
        // counted; 1 ft outside (-2,001 and 100,001) the position stays with no altitude and no
        // rate, and the row is counted once.
        for (altitude, kept) in [
            (-2_001, false),
            (-2_000, true),
            (100_000, true),
            (100_001, false),
        ] {
            let (event, counted) = parse_event_line_counted(&position_line(&altitude.to_string()))
                .expect("the position is kept");
            assert_eq!(counted, !kept, "{altitude}");
            let crate::input::EventKind::Position {
                latitude_e7,
                altitude_ft,
                vertical_rate_fpm,
                ..
            } = event.kind
            else {
                panic!("not a position");
            };
            assert_eq!(latitude_e7, 410_000_000);
            assert_eq!(altitude_ft, kept.then_some(altitude), "{altitude}");
            assert_eq!(vertical_rate_fpm, kept.then_some(500), "{altitude}");
        }
    }

    // REQ: OA-REG-027
    #[test]
    fn a_malformed_altitude_is_still_a_parse_error_and_an_absent_one_is_not_counted() {
        assert_eq!(
            parse_event_line(&position_line("12x")).map(|_| ()),
            Err(InputError::InvalidInteger)
        );
        let (_, counted) = parse_event_line_counted(&position_line("-")).unwrap();
        assert!(!counted);
    }

    // REQ: OA-REG-027
    #[test]
    fn a_position_without_altitude_round_trips_through_the_serializer() {
        // 100,001 ft is dropped on parse; the serialized row has "-" and reparses identically.
        let event = parse_event_line(&position_line("100001")).unwrap();
        let text = serialize_recorded_events(std::slice::from_ref(&event)).unwrap();
        let row = text.lines().nth(1).unwrap();
        let reparsed = parse_event_line_counted(row).unwrap();
        assert_eq!(reparsed, (event, false));
    }

    #[test]
    fn padded_sfdps_centre_and_short_plan_id_round_trip_without_aliasing() {
        let centre_text = "ZAU";
        let plan_text = "FP7";
        let line = format!(
            "v1\t2000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\t000000\t{centre_text}\tFLIGHT\tPLAN\t{plan_text}\t2"
        );
        let event = parse_event_line(&line).unwrap();
        assert!(is_valid_centre_code(&event.centre));
        assert_eq!(
            event.centre.get(..centre_text.len()),
            Some(centre_text.as_bytes())
        );
        assert!(event
            .centre
            .get(centre_text.len()..)
            .is_some_and(|padding| padding.iter().all(|byte| *byte == 0)));
        let crate::input::EventKind::Flight(crate::input::FlightOperation::SetPlan {
            plan_id, ..
        }) = event.kind
        else {
            panic!("short plan identifier did not parse as a plan operation");
        };
        assert_eq!(plan_id.get(..plan_text.len()), Some(plan_text.as_bytes()));
        assert!(plan_id
            .get(plan_text.len()..)
            .is_some_and(|padding| padding.iter().all(|byte| *byte == 0)));

        let serialized = serialize_recorded_events(&[event]).unwrap();
        let mut lines = serialized.lines();
        assert_eq!(lines.next(), Some("OA-RS\t1"));
        let row = lines.next().unwrap();
        assert!(lines.next().is_none());
        let round_trip = parse_event_line(row).unwrap();
        assert_eq!(round_trip, event);
    }

    // Derivation: 1,000 mm is the floor (`MIN_POS_SIGMA_MM`, 1 m, under the NACp 11 per-axis
    // bound of 3 m / 2.4477 = 1.23 m), so 999 mm is refused and 1,000 mm accepted; a row with no
    // ACCURACY group takes the unknown accuracy (926 m / 2.4477 = 378,307 mm), flagged low quality.
    // REQ: OA-REG-021
    #[test]
    fn a_position_accuracy_is_bounded_and_defaults_to_unknown() {
        let pos = "v1\t20\t10\t6\tSURVEILLANCE\t00000000000000000000000000003344\tABCDEF\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0";
        let accuracy = |line: &str| match parse_event_line(line).map(|event| event.kind) {
            Ok(crate::input::EventKind::Position { accuracy, .. }) => Some(accuracy),
            _ => None,
        };
        assert_eq!(
            accuracy(&format!("{pos}\tACCURACY\t999\t2000\t0\tOK")),
            None
        );
        let floor = accuracy(&format!("{pos}\tACCURACY\t1000\t2000\t0\tOK")).unwrap();
        assert_eq!((floor.pos_sigma_mm, floor.low_quality), (1_000, false));
        let unknown = accuracy(pos).unwrap();
        assert_eq!(unknown, crate::input::PositionAccuracy::UNKNOWN);
        assert_eq!((unknown.pos_sigma_mm, unknown.low_quality), (378_307, true));
    }

    #[test]
    fn padded_code_fields_reject_internal_nul_bytes() {
        let valid = "v1\t2000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT\tPLAN\tFP7\t2";
        let invalid_centre = valid.replace("\tZAU\t", "\tZ\0AU\t");
        let invalid_plan = valid.replace("\tFP7\t", "\tF\0P7\t");
        assert!(parse_event_line(&invalid_centre).is_err());
        assert!(parse_event_line(&invalid_plan).is_err());

        let valid_centre = parse_event_line(valid).unwrap().centre;
        let mut embedded_nul = valid_centre;
        embedded_nul[1] = 0;
        embedded_nul[2] = b'A';
        assert!(!is_valid_centre_code(&embedded_nul));
    }

    // REQ: OA-FLT-072
    #[test]
    fn an_aircraft_type_line_parses_round_trips_and_a_bad_one_is_refused() {
        let line = "v1\t2000000000\t1000000000\t7\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT\tTYPE\tB738";
        let event = parse_event_line(line).unwrap();
        assert!(matches!(
            event.kind,
            crate::input::EventKind::Flight(crate::input::FlightOperation::SetAircraftType {
                code
            }) if code == *b"B738"
        ));
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let row = serialized.split_terminator('\n').nth(1).unwrap();
        assert!(row.ends_with("\tTYPE\tB738"), "{row}");
        assert_eq!(parse_event_line(row).unwrap(), event);
        // A fifth character, a missing value and an extra part are not a type line.
        for bad in [
            line.replace("B738", "B7388"),
            line.replace("\tB738", ""),
            format!("{line}\tX"),
        ] {
            assert!(parse_event_line(&bad).is_err(), "{bad}");
        }
        // A value the flight table would refuse is not written either.
        let mut bad = event;
        bad.kind =
            crate::input::EventKind::Flight(crate::input::FlightOperation::SetAircraftType {
                code: *b"b738",
            });
        assert!(serialize_recorded_events(&[bad]).is_err());
    }

    // REQ: OA-FLT-083
    #[test]
    fn a_beacon_line_parses_round_trips_and_a_bad_one_is_refused() {
        let line = "v1\t2000000000\t1000000000\t7\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT\tBEACON\t4123";
        let event = parse_event_line(line).unwrap();
        assert!(matches!(
            event.kind,
            crate::input::EventKind::Flight(crate::input::FlightOperation::SetBeacon {
                code: 0o4123
            })
        ));
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let row = serialized.split_terminator('\n').nth(1).unwrap();
        assert!(row.ends_with("\tBEACON\t4123"), "{row}");
        assert_eq!(parse_event_line(row).unwrap(), event);
        // A digit above 7, a short or long code, a missing value and an extra part are not a beacon
        // line.
        for bad in [
            line.replace("4123", "4128"),
            line.replace("4123", "412"),
            line.replace("4123", "41234"),
            line.replace("\t4123", ""),
            format!("{line}\tX"),
        ] {
            assert!(parse_event_line(&bad).is_err(), "{bad}");
        }
        // 0000 and a code over 7777 are not written either.
        for code in [0, 0o10000] {
            let mut bad = event;
            bad.kind =
                crate::input::EventKind::Flight(crate::input::FlightOperation::SetBeacon { code });
            assert!(serialize_recorded_events(&[bad]).is_err(), "{code}");
        }
    }

    #[test]
    fn identity_wire_format_preserves_absent_source_fields() {
        // Kills whole-row refusal of a valid callsign-only OP_IDENTITY source update.
        let line = "v1\t2000000000\t1000000000\t7\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT\tIDENTITY_PARTIAL\tABC123\t-\t-";
        let event = parse_event_line(line).unwrap();
        assert!(matches!(
            event.kind,
            crate::input::EventKind::Flight(crate::input::FlightOperation::SetIdentity {
                callsign,
                departure,
                arrival,
            }) if callsign.get(..6) == Some(&b"ABC123"[..])
                && departure == [0; 12] && arrival == [0; 12]
        ));
        let serialized = serialize_recorded_events(&[event]).unwrap();
        assert!(serialized.contains("\tIDENTITY_PARTIAL\t"));
        let row = serialized.split_terminator('\n').nth(1).unwrap();
        assert_eq!(parse_event_line(row).unwrap(), event);

        let legacy_line = line
            .replace("IDENTITY_PARTIAL", "IDENTITY")
            .replace("ABC123\t-\t-", "-\tKAAA\tKBBB");
        let legacy = parse_event_line(&legacy_line).unwrap();
        assert!(matches!(
            legacy.kind,
            crate::input::EventKind::Flight(crate::input::FlightOperation::SetIdentity {
                callsign,
                departure,
                arrival,
            }) if callsign.first() == Some(&b'-')
                && departure.get(..4) == Some(b"KAAA")
                && arrival.get(..4) == Some(b"KBBB")
        ));
        let legacy_serialized = serialize_recorded_events(&[legacy]).unwrap();
        assert!(legacy_serialized.contains("\tIDENTITY\t-\tKAAA\tKBBB"));
    }

    #[test]
    fn raw_receipt_extension_round_trips_and_refuses_out_of_envelope_values() {
        let line = "v1\t2000000000\t1000000000\t7\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT\tIDENTITY_PARTIAL\tABC123\t-\t-\tRAWRECEIPT\t1999999999";
        let event = parse_event_line(line).unwrap();
        assert_eq!(event.receipt_ns, 2_000_000_000);
        assert_eq!(event.input_receipt_ns, 1_999_999_999);
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let row = serialized.lines().nth(1).unwrap();
        assert!(row.ends_with("\tRAWRECEIPT\t1999999999"));
        assert_eq!(parse_event_line(row).unwrap(), event);

        let future_raw = line.replace("1999999999", "2000000001");
        assert!(parse_event_line(&future_raw).is_err());
        let source_after_raw = line.replace("1000000000", "2000000000");
        assert!(parse_event_line(&source_after_raw).is_err());
    }

    // REQ: OA-REG-011
    #[test]
    fn explicit_ground_row_round_trips_without_fabricated_position_or_flight_identity() {
        let line = "v1\t2000000000\t1000000000\t9\tSURVEILLANCE\t00000000000000000000000000000000\tABCDEF\tZAU\tGROUND";
        let event = parse_event_line(line).unwrap();
        assert_eq!(event.identity.flight_gufi, 0);
        assert_ne!(event.identity.aircraft_address, 0);
        assert_eq!(event.kind, crate::input::EventKind::Ground);
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let mut rows = serialized.lines();
        assert_eq!(rows.next(), Some("OA-RS\t1"));
        let encoded = rows.next().unwrap();
        assert!(rows.next().is_none());
        assert!(encoded.ends_with("\tGROUND"));
        assert_eq!(parse_event_line(encoded).unwrap(), event);
        let associated = line.replace(
            "00000000000000000000000000000000",
            "00000000000000000000000000000001",
        );
        assert!(parse_event_line(&associated).is_err());
        let missing_address = line.replace("ABCDEF", "000000");
        assert!(parse_event_line(&missing_address).is_err());
        let wrong_source = line.replacen("SURVEILLANCE", "FLIGHT", 1);
        assert!(parse_event_line(&wrong_source).is_err());
        // An anonymous (non-ICAO, bit 24) address is a valid ground key; past it is out of range.
        assert!(parse_event_line(&line.replace("ABCDEF", "1000000")).is_ok());
        let wide_address = line.replace("ABCDEF", "2000000");
        assert_eq!(
            parse_event_line(&wide_address),
            Err(crate::input::InputError::AddressOutOfRange)
        );
    }

    #[test]
    fn ground_unknown_row_round_trips_without_an_airborne_or_filter_claim() {
        let line = "v1\t3000000000\t2000000000\t10\tSURVEILLANCE\t00000000000000000000000000000000\tABCDEF\tZAU\tGROUND_UNKNOWN";
        let event = parse_event_line(line).unwrap();
        assert_eq!(event.identity.flight_gufi, 0);
        assert_eq!(event.identity.aircraft_address, 0xabcdef);
        assert_eq!(event.kind, crate::input::EventKind::GroundUnknown);
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let row = serialized.lines().nth(1).unwrap();
        assert!(row.ends_with("\tGROUND_UNKNOWN"));
        assert_eq!(parse_event_line(row).unwrap(), event);

        let associated = line.replace(
            "00000000000000000000000000000000",
            "00000000000000000000000000000001",
        );
        assert!(parse_event_line(&associated).is_err());
        let wrong_source = line.replacen("SURVEILLANCE", "FLIGHT", 1);
        assert!(parse_event_line(&wrong_source).is_err());
    }

    // Derivation: an emergency status row is a surveillance row with no flight identity, an
    // address and the 3-bit state as its last column; it writes back the same row, and a state
    // above 7, a missing or non-numeric state, a flight identity, no address and another source
    // are each refused.
    // REQ: OA-ADSB-179
    #[test]
    fn an_emergency_status_row_round_trips_and_a_malformed_one_is_refused() {
        let line = "v1\t2000000000\t1000000000\t9\tSURVEILLANCE\t00000000000000000000000000000000\tABCDEF\tZAU\tEMERGENCY\t5";
        let event = parse_event_line(line).unwrap();
        assert_eq!(event.identity.flight_gufi, 0);
        assert_eq!(event.identity.aircraft_address, 0xabcdef);
        assert_eq!(
            event.kind,
            crate::input::EventKind::EmergencyStatus { status: 5 }
        );
        let serialized = serialize_recorded_events(&[event]).unwrap();
        let row = serialized.lines().nth(1).unwrap();
        assert!(row.ends_with("\tEMERGENCY\t5"));
        assert_eq!(parse_event_line(row).unwrap(), event);
        for status in 0..=7 {
            let row = line.replace("EMERGENCY\t5", &format!("EMERGENCY\t{status}"));
            assert!(parse_event_line(&row).is_ok(), "{status}");
        }
        for bad in [
            line.replace("EMERGENCY\t5", "EMERGENCY\t8"),
            line.replace("EMERGENCY\t5", "EMERGENCY\t-1"),
            line.replace("EMERGENCY\t5", "EMERGENCY\tX"),
            line.replace("EMERGENCY\t5", "EMERGENCY"),
            line.replace("EMERGENCY\t5", "EMERGENCY\t5\t5"),
            line.replace(
                "00000000000000000000000000000000",
                "00000000000000000000000000000001",
            ),
            line.replace("ABCDEF", "000000"),
            line.replacen("SURVEILLANCE", "FLIGHT", 1),
            line.replace("ABCDEF", "2000000"),
        ] {
            assert!(parse_event_line(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_source_lifecycle_and_unit_sector_as_separate_fields() {
        let prefix = "v1\t2000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU\tFLIGHT";
        for (name, expected) in [
            ("DEPART", super::FlightOperation::Depart),
            ("COMPLETE", super::FlightOperation::Complete),
            ("CANCEL", super::FlightOperation::Cancel),
            ("DROP", super::FlightOperation::Drop),
        ] {
            let event = parse_event_line(&format!("{prefix}\t{name}")).unwrap();
            assert_eq!(event.kind, super::EventKind::Flight(expected));
        }

        let event = parse_event_line(&format!("{prefix}\tOWNER_PARTS\tZXX\t03")).unwrap();
        assert_eq!(
            event.kind,
            super::EventKind::Flight(super::FlightOperation::SetOwnerParts {
                unit_code: *b"ZXX\0",
                sector_code: *b"03\0\0",
            })
        );
        let missing_sector = parse_event_line(&format!("{prefix}\tOWNER_PARTS\tZXX\t-")).unwrap();
        assert_eq!(
            missing_sector.kind,
            super::EventKind::Flight(super::FlightOperation::SetOwnerParts {
                unit_code: *b"ZXX\0",
                sector_code: [0; 4],
            })
        );
    }

    const SQUAWK_POS: &str = "v1\t20\t10\t6\tSURVEILLANCE\t00000000000000000000000000003344\tABCDEF\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0";

    fn squawk_of(line: &str) -> Option<Option<u16>> {
        match parse_event_line(line).map(|event| event.kind) {
            Ok(crate::input::EventKind::Position { squawk, .. }) => Some(squawk),
            _ => None,
        }
    }

    // Derivation: the group is `SQUAWK` and exactly four octal digits, the 12-bit code. 0000 is 0,
    // 7700 is 7*512 + 7*64 = 4032, 7777 is 4095, the largest. Five digits (10000), three digits
    // (777), an 8 or 9 digit, a letter, an empty value and a missing value are parse errors; a row
    // without the group has `None`, never zero.
    // REQ: OA-REG-026
    #[test]
    fn a_squawk_group_is_four_octal_digits_and_absent_is_none() {
        let acc = "\tACCURACY\t10000\t2000\t0\tOK";
        assert_eq!(squawk_of(SQUAWK_POS), Some(None));
        assert_eq!(squawk_of(&format!("{SQUAWK_POS}{acc}")), Some(None));
        for (text, code) in [
            ("0000", 0),
            ("0001", 1),
            ("1200", 0o1200),
            ("7500", 0o7500),
            ("7600", 0o7600),
            ("7700", 4032),
            ("7777", 4095),
        ] {
            let line = format!("{SQUAWK_POS}{acc}\tSQUAWK\t{text}");
            assert_eq!(squawk_of(&line), Some(Some(code)), "{text}");
        }
        for text in [
            "10000", "777", "7778", "7708", "8000", "9999", "770a", "", "-770", "+770", "77 0",
        ] {
            let line = format!("{SQUAWK_POS}{acc}\tSQUAWK\t{text}");
            assert_eq!(squawk_of(&line), None, "{text:?}");
        }
        // A missing value, trailing fields and a group out of order are errors.
        assert_eq!(squawk_of(&format!("{SQUAWK_POS}{acc}\tSQUAWK")), None);
        assert_eq!(
            squawk_of(&format!("{SQUAWK_POS}{acc}\tSQUAWK\t7700\tX")),
            None
        );
        assert_eq!(squawk_of(&format!("{SQUAWK_POS}\tSQUAWK\t7700{acc}")), None);
        assert_eq!(squawk_of(&format!("{SQUAWK_POS}{acc}\tX\t7700")), None);
        // With a callsign group in front, and without an accuracy group.
        let line = format!("{SQUAWK_POS}\tCALLSIGN\tN123AB{acc}\tSQUAWK\t7600");
        assert_eq!(squawk_of(&line), Some(Some(0o7600)));
        assert_eq!(
            squawk_of(&format!("{SQUAWK_POS}\tSQUAWK\t7500")),
            Some(Some(0o7500))
        );
    }

    // Derivation: the serializer writes the group exactly when a code is held, as four zero-padded
    // octal digits, so the parse of the row is the event (code 7 is `0007`, 0 is `0000`).
    // REQ: OA-REG-026
    #[test]
    fn a_squawk_round_trips_exactly_through_the_row_text() {
        for (code, digits) in [
            (None, None),
            (Some(0), Some("0000")),
            (Some(7), Some("0007")),
            (Some(0o7700), Some("7700")),
            (Some(0o7777), Some("7777")),
        ] {
            let line = format!("{SQUAWK_POS}\tACCURACY\t10000\t2000\t0\tOK");
            let mut event = parse_event_line(&line).unwrap();
            if let crate::input::EventKind::Position { squawk, .. } = &mut event.kind {
                *squawk = code;
            }
            let serialized = serialize_recorded_events(&[event]).unwrap();
            let row = serialized.lines().nth(1).unwrap();
            match digits {
                Some(d) => assert!(row.ends_with(&format!("\tSQUAWK\t{d}")), "{row}"),
                None => assert!(!row.contains("SQUAWK")),
            }
            assert_eq!(parse_event_line(row).unwrap(), event);
        }
        // A code above 0o7777 cannot be written.
        let mut event = parse_event_line(SQUAWK_POS).unwrap();
        if let crate::input::EventKind::Position { squawk, .. } = &mut event.kind {
            *squawk = Some(0o7777 + 1);
        }
        assert!(serialize_recorded_events(&[event]).is_err());
    }

    // Derivation: the group is `KIND` and one of the four non-direct kinds, after any SQUAWK; a
    // direct report never writes it (so every row written before kinds existed is the row it was),
    // and `adsb` (the direct kind, which is never written) and any other word are refused.
    // REQ: OA-TRK-463, OA-TRK-473, OA-ADSB-181, OA-ADSB-184
    #[test]
    fn a_kind_group_names_a_source_other_than_direct_and_direct_is_never_written() {
        use oa_track::source_contract::ReportKind;
        let acc = "\tACCURACY\t10000\t2000\t0\tOK";
        let kind_of = |line: &str| match parse_event_line(line).map(|e| e.kind) {
            Ok(crate::input::EventKind::Position { accuracy, .. }) => Some(accuracy.kind),
            _ => None,
        };
        assert_eq!(
            kind_of(&format!("{SQUAWK_POS}{acc}")),
            Some(ReportKind::Direct)
        );
        for (text, kind) in [
            ("adsr", ReportKind::Adsr),
            ("tisb", ReportKind::Tisb),
            ("mlat", ReportKind::Mlat),
            ("other", ReportKind::Other),
            ("wam", ReportKind::Wam),
        ] {
            let line = format!("{SQUAWK_POS}{acc}\tKIND\t{text}");
            assert_eq!(kind_of(&line), Some(kind), "{text}");
            // With a code before it, and serialized back the same.
            let with_code = format!("{SQUAWK_POS}{acc}\tSQUAWK\t1200\tKIND\t{text}");
            assert_eq!(kind_of(&with_code), Some(kind), "{text}");
            let event = parse_event_line(&with_code).unwrap();
            let row = serialize_recorded_events(&[event]).unwrap();
            let row = row.lines().nth(1).unwrap();
            assert!(row.ends_with(&format!("\tKIND\t{text}")), "{row}");
            assert_eq!(parse_event_line(row).unwrap(), event);
        }
        for bad in ["adsb", "direct", "ADSR", "", "radar"] {
            let line = format!("{SQUAWK_POS}{acc}\tKIND\t{bad}");
            assert_eq!(kind_of(&line), None, "{bad:?}");
        }
        assert_eq!(kind_of(&format!("{SQUAWK_POS}{acc}\tKIND")), None);
        assert_eq!(kind_of(&format!("{SQUAWK_POS}{acc}\tKIND\tadsr\tX")), None);
        // A direct report writes no group at all.
        let event = parse_event_line(&format!("{SQUAWK_POS}{acc}")).unwrap();
        let row = serialize_recorded_events(&[event]).unwrap();
        assert!(!row.contains("KIND"), "{row}");
    }

    // Derivation: `squawk_octal_text` pads to four octal digits and refuses above 4095.
    // REQ: OA-REG-026
    #[test]
    fn the_octal_text_of_a_code_is_four_digits_up_to_the_limit() {
        use super::{squawk_octal_text, MAX_SQUAWK};
        assert_eq!(MAX_SQUAWK, 4095);
        assert_eq!(squawk_octal_text(0).as_deref(), Some("0000"));
        assert_eq!(squawk_octal_text(8).as_deref(), Some("0010"));
        assert_eq!(squawk_octal_text(MAX_SQUAWK).as_deref(), Some("7777"));
        assert_eq!(squawk_octal_text(MAX_SQUAWK + 1), None);
    }
}
