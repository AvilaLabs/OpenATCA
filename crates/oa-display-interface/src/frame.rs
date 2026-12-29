//! The presentation frame as plain data: the header and the six sections of
//! `docs/interface/PRESENTATION_FRAME.md`. Nothing here decides anything; the engine fills it and
//! a display reads it.

use crate::text::Text;
use alloc::vec::Vec;

/// The interface major version this crate writes and reads. A frame of another major version is
/// refused whole.
pub const INTERFACE_MAJOR: u16 = 1;
/// The interface minor version this crate writes. A frame of a higher minor is read: what this
/// version does not know is skipped by the rules of the specification.
pub const INTERFACE_MINOR: u16 = 1;
/// The minor version of a frame that carries aural events (section 11). The encoder states it, in
/// place of a lower one, only for a frame that has the section: a frame with no aural event is the
/// bytes of minor 1, so a display of minor 1 reads every frame an engine of this version writes.
pub const INTERFACE_MINOR_AURAL: u16 = 2;

/// Section tags.
pub const SECTION_TRACKS: u16 = 1;
pub const SECTION_FLIGHTS: u16 = 2;
pub const SECTION_ALERTS: u16 = 3;
pub const SECTION_STATUS: u16 = 4;
pub const SECTION_LISTS: u16 = 5;
pub const SECTION_ENTRIES: u16 = 6;
pub const SECTION_ROUTES: u16 = 7;
/// Minor 1: the areas of the inhibitions in force.
pub const SECTION_INHIBITS: u16 = 8;
/// Minor 1: the facts of the picture that no record carries.
pub const SECTION_FACTS: u16 = 9;
/// Minor 1: the marks, outlines and notices the picture draws that no other section carries.
pub const SECTION_OVERLAYS: u16 = 10;
/// Minor 2: the aural alert events. The section is written only while it has a record.
pub const SECTION_AURAL: u16 = 11;

/// Minor 3: the emergencies a controller has marked, with their details (OA-CA-094 to 100). The
/// section is written only while it has a record.
pub const SECTION_EMERGENCIES: u16 = 13;
/// The minor version of a frame that carries section 13, stated as
/// [`INTERFACE_MINOR_AURAL`] is for section 11.
pub const INTERFACE_MINOR_EMERGENCIES: u16 = 3;

/// Whether this version marks the section `tag` required: a display that does not know a required
/// section refuses the frame. Tracks, alerts, status and entry results are required; flight data,
/// the lists, the routes, the inhibit areas, the facts, the overlays and the aural events are not.
pub const fn section_required(tag: u16) -> bool {
    matches!(
        tag,
        SECTION_TRACKS | SECTION_ALERTS | SECTION_STATUS | SECTION_ENTRIES
    )
}

/// Frame header fields the engine states; the lengths, the section count and the digest are
/// written by the encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub major: u16,
    pub minor: u16,
    /// SHA-256 of the engine build text.
    pub build_id: [u8; 32],
    /// SHA-256 of the adaptation the engine runs on.
    pub adaptation: [u8; 32],
    /// The engine's update number: one more for each frame.
    pub sequence: u64,
    /// The engine time of the update, nanoseconds since the Unix epoch.
    pub engine_time_ns: i64,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            major: INTERFACE_MAJOR,
            minor: INTERFACE_MINOR,
            build_id: [0; 32],
            adaptation: [0; 32],
            sequence: 0,
            engine_time_ns: 0,
        }
    }
}

/// `TrackRecord::key_kind`: the key is an aircraft address.
pub const KEY_ADDRESS: u8 = 0;
/// `TrackRecord::key_kind`: the key is a radar handle, with no confirmed address.
pub const KEY_RADAR_HANDLE: u8 = 1;

/// `TrackRecord::altitude_kind`: no altitude is known.
pub const ALT_UNKNOWN: u8 = 0;
/// `TrackRecord::altitude_kind`: the aircraft reported it.
pub const ALT_REPORTED: u8 = 1;

/// `TrackRecord::beacon_state`: the track holds no code.
pub const BEACON_NONE: u8 = 0;
/// A code given within the engine's code age limit, with no disagreement between sources.
pub const BEACON_CURRENT: u8 = 1;
/// A code last given longer ago than the limit.
pub const BEACON_STALE: u8 = 2;
/// Two sources gave codes at odds at one time: no code is held as known.
pub const BEACON_CONFLICT: u8 = 3;

/// `TrackRecord::source_mix` when the engine does not state which sources built the track: the
/// tracker keeps no per-track source set.
pub const SOURCE_MIX_NOT_PROVIDED: u8 = 0xFF;
/// `TrackRecord::east_mmps`, `north_mmps` and `vertical_rate_fpm` when the engine states none (a
/// first report has no velocity; a track with no altitude has no rate).
pub const NOT_PROVIDED_I32: i32 = i32::MIN;
/// `TrackRecord::r95_mm` when the engine states none (a first report has no radius).
pub const R95_NOT_PROVIDED: u32 = u32::MAX;

/// `TrackRecord::beacon_code` when the track has none: the code is four octal digits, so this
/// value is no code.
pub const NO_BEACON_CODE: u16 = 0xFFFF;
/// `TrackRecord::meas_age_ms` when the age is not known.
pub const AGE_UNKNOWN: u32 = u32::MAX;

/// `TrackRecord::doubt` bits. Bits 0 to 15 are the scope's own target flags, bit for bit, so the
/// scope and the frame say the same of a track; the engine sets each from what it holds.
pub const DOUBT_COAST: u32 = 1 << 0;
pub const DOUBT_UNCERTAIN: u32 = 1 << 1;
/// Two callsigns were heard for the address at one instant.
pub const DOUBT_CALLSIGN_CONFLICT: u32 = 1 << 2;
pub const DOUBT_RADAR_DISAGREES: u32 = 1 << 3;
pub const DOUBT_MOVE_UNCONFIRMED: u32 = 1 << 4;
pub const DOUBT_IDENTITY_UNCONFIRMED: u32 = 1 << 5;
pub const DOUBT_LOW_QUALITY: u32 = 1 << 6;
pub const DOUBT_ON_GROUND: u32 = 1 << 7;
pub const DOUBT_GROUND_UNKNOWN: u32 = 1 << 8;
pub const DOUBT_FLIGHT_PLAN: u32 = 1 << 9;
pub const DOUBT_MEASUREMENT_OLD: u32 = 1 << 10;
pub const DOUBT_MEASUREMENT_AGE_UNKNOWN: u32 = 1 << 11;
pub const DOUBT_CA_INHIBITED: u32 = 1 << 12;
pub const DOUBT_DUPLICATE_CODE: u32 = 1 << 13;
/// Two sources gave codes at odds: the track may be two aircraft (the scope's `T_TWO_AIRCRAFT`).
pub const DOUBT_TWO_AIRCRAFT: u32 = 1 << 14;
/// The conflict alert held the track's 95 percent radius to its cap (the scope's `RCAP`).
pub const DOUBT_RCAP: u32 = 1 << 15;
/// The track was reacquired after a gap.
pub const DOUBT_REACQUIRED: u32 = 1 << 16;
/// The tracker's radar fusion split the track between radars.
pub const DOUBT_RADARS_SPLIT: u32 = 1 << 17;
/// The record is a first report: an aircraft the tracker has not yet confirmed.
pub const DOUBT_FIRST_REPORT: u32 = 1 << 18;
/// The position check holds the aircraft's reported position suspect (the scope's `POS?`).
pub const DOUBT_POSITION: u32 = 1 << 19;
/// The controller suspended the track's data block (JO 7110.65 5-14-8): the block is not drawn.
/// Presentation only; nothing else about the track changes.
pub const DOUBT_BLOCK_SUSPENDED: u32 = 1 << 20;
/// The bits of 7, 8, 9, 12 and 13 (ground, flight plan, CA inhibited, duplicate code) and 2 (callsign
/// conflict) are the scope's, which a profile that draws no scope does not make: the engine did
/// not state them for this track.
pub const DOUBT_SCOPE_BITS_NOT_PROVIDED: u32 = 1 << 31;

/// One displayed track. Section 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackRecord {
    pub key: u32,
    pub key_kind: u8,
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// [`NO_ALTITUDE`] when altitude_kind is [`ALT_UNKNOWN`].
    pub altitude_ft: i32,
    pub altitude_kind: u8,
    pub east_mmps: i32,
    pub north_mmps: i32,
    pub vertical_rate_fpm: i32,
    /// The callsign, padded with spaces; all spaces when none is known.
    pub callsign: [u8; 8],
    pub beacon_code: u16,
    /// The beacon code's state as the scope's data block reads it.
    pub beacon_state: u8,
    /// Bit set of the sources the track was built from; 0 when the engine does not say.
    pub source_mix: u8,
    pub doubt: u32,
    pub r95_mm: u32,
    pub meas_age_ms: u32,
    /// What the scope draws of the track beyond the fields above (minor 1); `None` for a record
    /// that carries none, as every record of a 1.0 frame and a first report.
    pub scope: Option<ScopeTarget>,
}

/// `ScopeTarget::detail`: the data block shows the flight's full detail.
pub const DETAIL_FULL: u8 = 0;
/// The altitude is known but no flight view corroborates the aircraft.
pub const DETAIL_ALTITUDE_ONLY: u8 = 1;
/// The aircraft is drawn as a symbol and has no block.
pub const DETAIL_SYMBOL_ONLY: u8 = 2;

/// `ScopeTarget::ground`: the track's own ground bits stand.
pub const GROUND_NOT_REPORTED: u8 = 0;
/// The aircraft is known airborne.
pub const GROUND_AIRBORNE: u8 = 1;
/// The aircraft is on the ground.
pub const GROUND_ON: u8 = 2;
/// The ground state is not known.
pub const GROUND_UNKNOWN: u8 = 3;

/// `ScopeTarget::claims`: the address was reported from two places no aircraft could have flown
/// between.
pub const CLAIM_ADDRESS: u8 = 1;
/// Two live addresses carry one usable callsign.
pub const CLAIM_CALLSIGN: u8 = 2;
/// A callsign changed and changed back within 60 seconds.
pub const CLAIM_CS_CHANGED: u8 = 4;
/// A separation minimum below 5 NM can apply where the aircraft is and it is not eligible: `ISR`
/// (bit 5; bits 3 and 4 are the position doubt and the suspended block, read from the doubt word).
pub const CLAIM_ISR: u8 = 32;

/// `ScopeTarget::held`: the flight view names a callsign.
pub const HELD_CALLSIGN: u8 = 1;
/// The flight has one assigned level.
pub const HELD_ASSIGNED: u8 = 2;
/// The flight has one interim level.
pub const HELD_INTERIM: u8 = 4;
/// The flight view names an owner.
pub const HELD_OWNER: u8 = 8;
/// A flight plan claims the aircraft but is not shown (`FP?`).
pub const HELD_PLAN_DOUBT: u8 = 16;

/// What the scope draws of one track, as the engine states it: the columns of the scope's
/// target, and the block policy the engine chose for the aircraft. Minor 1.
///
/// The columns are in the units the scope draws them in (a track in tenths of a degree, a speed in
/// tenths of a knot, a radius in metres as a 32-bit float), so a display draws what the engine
/// computed and does not compute it again. `trail` positions are in the frame's pool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScopeTarget {
    /// Altitude, feet, or the engine's not-provided value ([`SCOPE_NO_ALT`]).
    pub alt_ft: i32,
    pub ident_age_s: u32,
    /// The 95 percent radius, metres, as the bits of an `f32`; not positive or not a number when
    /// the engine has none.
    pub r95_m_bits: u32,
    /// The callsign as the scope draws it: NUL or space padded, all NUL when absent.
    pub callsign: [u8; 8],
    pub track_ddeg: u16,
    pub gs_dkt: u16,
    pub reacq_age_s: u16,
    pub ident: u16,
    /// The scope's own target flags (the low 16 doubt bits), including the conflict alert
    /// inhibit and radius-cap marks.
    pub flags: u16,
    pub vrate_fpm: i16,
    pub ident_state: u8,
    pub meas_age_s: u16,
    pub trail_len: u8,
    /// Where the track's trail begins in [`PresentationFrame::trail_points`]; not on the wire.
    pub first_trail: u32,
    /// `DETAIL_*`.
    pub detail: u8,
    /// `GROUND_*`.
    pub ground: u8,
    /// `CLAIM_*` bits.
    pub claims: u8,
    /// `HELD_*` bits: which of the four values below the flight view gave.
    pub held: u8,
    pub flight_callsign: [u8; 8],
    pub assigned_ft: i32,
    pub interim_ft: i32,
    pub owner: [u8; 8],
    /// `RING_*` bits: what the engine states of the aircraft's 3 NM ring.
    pub ring: u8,
}

/// `ScopeTarget::ring`: 3 NM separation applies to the aircraft (inside a 3 NM area and eligible),
/// so a ring may be drawn at it.
pub const RING_ELIGIBLE: u8 = 1;

/// `ScopeTarget::alt_ft` when the engine states no altitude.
pub const SCOPE_NO_ALT: i32 = i32::MIN;

/// One position of a track's trail, newest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrailPoint {
    pub lat_e7: i32,
    pub lon_e7: i32,
}

/// `FlightRecord::join`: the plan is not joined to a track.
pub const JOIN_NONE: u8 = 0;
/// The plan is the track's by the aircraft address, and the session takes it as that aircraft's.
pub const JOIN_ADDRESS: u8 = 1;
/// The plan is joined by an assigned beacon code the position check confirmed.
pub const JOIN_CODE_CONFIRMED: u8 = 2;
/// The plan is joined by an assigned beacon code not yet confirmed.
pub const JOIN_CODE_UNCONFIRMED: u8 = 3;
/// The plan states the address of the track the key names, and the session does not take it as that
/// aircraft's (proposed, another callsign, not fresh, or several plans): a display must not draw it
/// as the aircraft's.
pub const JOIN_ADDRESS_UNCONFIRMED: u8 = 4;

/// `FlightRecord::altitude` value when no altitude is stated.
pub const NO_ALTITUDE: i32 = i32::MIN;

/// One flight with its plan data. Section 2. Its route and estimate are in section 7.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlightRecord {
    /// The address of the track the flight is joined to, 0 for none.
    pub key: u32,
    pub gufi: [u8; 16],
    pub callsign: [u8; 8],
    pub join: u8,
    pub plan_state: u8,
    pub assigned_ft: i32,
    pub interim_ft: i32,
    pub departure: [u8; 12],
    pub destination: [u8; 12],
    pub owner: [u8; 8],
    pub handoff_state: u8,
    pub handoff_from: [u8; 8],
    pub handoff_to: [u8; 8],
    pub handoff_accepted_by: [u8; 8],
    /// 1 when a point-out is open for the flight.
    pub pointout: u8,
    /// The flight view's own doubt bits: a set bit means that field is known to be unknown.
    pub doubt: u8,
}

/// `AlertRecord::net` values.
pub const NET_CONFLICT_ALERT: u8 = 0;
pub const NET_TERRAIN: u8 = 1;
pub const NET_MODE_C_INTRUDER: u8 = 2;
pub const NET_CONFLICT_PROBE: u8 = 3;
pub const NET_LEVEL_BUST: u8 = 4;
pub const NET_ROUTE_CONFORMANCE: u8 = 5;
pub const NET_FINAL_MONITOR: u8 = 6;
pub const NET_WAKE_CUE: u8 = 7;
pub const NET_CONVERGING_RUNWAY: u8 = 8;
pub const NET_SPECIAL_USE_AIRSPACE: u8 = 9;
/// An emergency transponder code or ADS-B emergency status (`docs/design/AURAL_ALERTS.md`). The net
/// has no grades; `key_b` is the emergency's Mode 3/A code (7400, 7500, 7600 or 7700) and `state`
/// the sources that state it, `EMERGENCY_SOURCE_*`.
pub const NET_EMERGENCY_CODE: u8 = 10;
/// `AlertRecord::state` of an emergency alert: the transponder's Mode 3/A code states it.
pub const EMERGENCY_SOURCE_CODE: u8 = 1;
/// The ADS-B emergency status states it (bits are or-ed when both do).
pub const EMERGENCY_SOURCE_ADSB: u8 = 2;

/// A controller's mark states it (OA-CA-094).
pub const EMERGENCY_SOURCE_CONTROLLER: u8 = 4;

/// `EmergencyRecord::flags`: the emergency belongs to a flight (`gufi`), not to a track alone.
pub const EMERGENCY_OF_FLIGHT: u8 = 1;
/// The aircraft is the track `key`, which the tracker holds; the frame may withhold it.
pub const EMERGENCY_ON_TRACK: u8 = 2;
/// The position and its time are stated.
pub const EMERGENCY_HAS_POSITION: u8 = 4;
/// The aircraft is the one selected on this scope.
pub const EMERGENCY_SELECTED: u8 = 8;
/// The label of the aircraft changed or was dropped and no controller has checked it: `was` is
/// the callsign it had.
pub const EMERGENCY_LABEL_CHANGED: u8 = 16;
/// The flight is handed to the facility `to` and the sender has not said it has passed the
/// emergency to it by voice.
pub const EMERGENCY_VOICE_DUE: u8 = 32;
/// The frame shows no surveillance, withheld or drawn raw: a track the record names is not shown.
pub const EMERGENCY_WITHHELD: u8 = 64;
/// With `found_ns`: that is when the aircraft went on the first track its mark has had, not when
/// it was found again.
pub const EMERGENCY_FIRST_TRACK: u8 = 128;
/// The same bit without `found_ns`: with no track, the mark waits, for five minutes at the most,
/// for a report of the track `key` that says what the aircraft is called: it has said nothing yet,
/// or what its newest says is not read. It goes on that track when it says the callsign the mark's
/// own aircraft had said, or that of its flight where it had said none.
pub const EMERGENCY_WAITS: u8 = 128;
/// The most records of section 13, and the most minutes of fuel and persons one states.
pub const EMERGENCIES_MAX: usize = 32;
pub const EMERGENCY_FUEL_MAX: u32 = 1_440;
pub const EMERGENCY_PERSONS_MAX: u32 = 999;
/// `AlertRecord::key_a` of an emergency alert that is on no track of the frame: this value with
/// the emergency's number. It is above every address and every radar handle in use, and such an
/// alert marks no aircraft (`mark_a` 0).
pub const EMERGENCY_UNATTACHED_KEY: u32 = 0x8000_0000;
/// The fuel minutes or persons of an [`EmergencyRecord`] that have not been stated.
pub const NOT_OBTAINED: u32 = u32::MAX;

/// `AlertRecord::grade` of a warning, the highest grade of the nets that grade.
pub const GRADE_WARNING: u8 = 3;

/// `AlertRecord::ack`: not acknowledged.
pub const ACK_UNACKNOWLEDGED: u8 = 0;
/// Acknowledged by a controller.
pub const ACK_ACKNOWLEDGED: u8 = 1;
/// Suppressed by a controller: still open, still in the list.
pub const ACK_SUPPRESSED: u8 = 2;

/// `AlertRecord::flags`, `StatusRecord::flags`: the engine marks the item required, and a
/// display may not drop, merge or reorder it.
pub const FLAG_REQUIRED: u8 = 1;
/// `AlertRecord::flags`: the alert is the business of the position this scope is. The engine sets it
/// on none when it does not know the position. The engine's order has these first within a grade.
pub const FLAG_POSITION: u8 = 2;

/// `AlertRecord::margin` when there is no time to loss or margin to state.
pub const NO_MARGIN: i32 = i32::MIN;

/// One open alert. Section 3.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlertRecord {
    pub net: u8,
    /// With `key_b`, `net` and `start_ns`: the alert's identity, which holds for its whole life.
    pub key_a: u32,
    pub key_b: u32,
    pub start_ns: i64,
    /// 0 for a net without grades, else 1 (least) to 3 (most urgent).
    pub grade: u8,
    pub ack: u8,
    pub flags: u8,
    /// The place of the alert in the engine's one order, 0 first.
    pub rank: u16,
    /// The aircraft the alert marks on the scope, 0 for none.
    pub mark_a: u32,
    pub mark_b: u32,
    /// Time to loss, or the margin the net states; the unit is the net's (the specification).
    pub margin: i32,
    /// The message number of the text, 0 when the text has none.
    pub msg: u16,
    /// The third part of the identity for the nets that need one (the final monitor's second
    /// runway); 0 for the others.
    pub key_c: u32,
    pub text: Text,
    /// Minor 1: the alert's own doubt flag (a `?` on its row).
    pub doubt: u8,
    /// Minor 1: 1 when this alert is the same as the one before it in its net in every key the
    /// net orders by, so a display that moves alerts it cannot draw to the front of a run of equals
    /// keeps the engine's order within the run.
    pub tie: u8,
    /// Minor 1: the state of a terrain alert's marker, `MARK_*`; 0 for the other nets.
    pub state: u8,
}

/// `AlertRecord::state` of a terrain alert: caution.
pub const MARK_CAUTION: u8 = 1;
/// A warning.
pub const MARK_WARNING: u8 = 2;
/// Protection lost: the alert ended without clearing.
pub const MARK_PROTECTION_LOST: u8 = 3;

/// `StatusRecord::kind` values.
pub const STATUS_FROZEN: u8 = 1;
pub const STATUS_TIME_INCONSISTENT: u8 = 2;
pub const STATUS_RECORD_INCOMPLETE: u8 = 3;
pub const STATUS_NET: u8 = 4;
pub const STATUS_NET_ALSO: u8 = 5;
pub const STATUS_PROBE_DEGRADED: u8 = 6;
pub const STATUS_PROBE_SUA: u8 = 7;
pub const STATUS_FEED: u8 = 8;
pub const STATUS_SURVEILLANCE_LOST: u8 = 9;
pub const STATUS_RAW_FALLBACK: u8 = 10;
pub const STATUS_LOG_STOPPED: u8 = 11;
pub const STATUS_LOG_BEHIND: u8 = 12;
pub const STATUS_INHIBIT: u8 = 13;
pub const STATUS_CAPACITY: u8 = 14;
pub const STATUS_NOT_PROVIDED: u8 = 15;
pub const STATUS_ALERT_END_NOT_AUDITED: u8 = 16;
pub const STATUS_POINTOUT_NOT_RECORDED: u8 = 17;
pub const STATUS_MODE: u8 = 18;
pub const STATUS_ISR: u8 = 19;
/// The display has not reported presenting its frames (`PRESENTATION_REPORT.md`, section 6). Written
/// only while the status stands, so a frame with none is the bytes it always was.
pub const STATUS_DISPLAY_NOT_PRESENTING: u8 = 20;
/// The display's last report on time named required items it did not present; the text counts them
/// by reason. Written only while the status stands.
pub const STATUS_REQUIRED_NOT_PRESENTED: u8 = 21;
/// The flight feed is lost (JO 7110.65 para 13-1-16): the plans, amendments and ownership shown may
/// not be current. `subject` is the feed's place in the engine's feed list (1), the text is the
/// feed line. Written only while the loss stands, in place of the feed status (kind 8) of that
/// feed, so a frame with no loss of flight data is the bytes it always was.
pub const STATUS_FLIGHT_DATA_LOST: u8 = 22;
/// The main system is lost and the picture is the dissimilar backup's, through the adapter
/// (`tools/oa-dis-adapter`, LS-005). `subject` 0 is the loss and its next step, 1 says what the backup's
/// picture holds (tracks and conflict alert only), 2 that its conflict alert work was incomplete.
/// Written only by the adapter, while the backup is the source, so a frame from the engine is the
/// bytes it always was.
pub const STATUS_BACKUP_TRACKING: u8 = 23;
/// The host the engine runs on did something the engine detected (`docs/design/OS_FAULTS.md`).
/// `subject` 0: the engine was restarted and the picture was absent for the time in the text; 1: the
/// host clock stepped, forward or back, by the amount in the text; 2: the engine's frames are late
/// against their deadline, by the amount in the text. Written only while the condition stands, so a
/// frame from a host with none is the bytes it always was.
pub const STATUS_HOST_FAULT: u8 = 24;
/// The engine has shed work that is not safety work (`docs/design/POWER_SHED.md`). `subject` 0: the
/// host is on battery, the text gives the minutes left when the host says them and names what is
/// shed; 1: the engine's late frames have shed the first ranks of that work, the text names them.
/// Every alert, every track and every safety net is unchanged by it. Written only while work is
/// shed, so a frame from an engine that sheds none is the bytes it always was.
pub const STATUS_SHED: u8 = 25;
/// The session is a training session: its traffic is simulated and nothing it shows is live
/// (`docs/design/TRAINING.md`). `subject` 0, the text TRAINING, required, no next step. Written
/// in every frame of a training session and in no other, so a frame from a live session is the
/// bytes it always was.
pub const STATUS_TRAINING: u8 = 26;
/// A flight with a marked emergency is handed to another facility, which the link does not give the
/// mark or the details (OA-CA-099): the text names the sending position and controller, who pass
/// them by voice. `subject` is the emergency's number (at most 255).
pub const STATUS_EMERGENCY_NOT_PASSED: u8 = 27;
/// Something of a marked emergency is to be checked (OA-CA-097): it came off its track (and waits
/// for a report of one it may be, where it does), its label changed or was dropped, it went on a
/// track by itself, or it points to the same aircraft as another. The text says which. `subject`
/// is the emergency's number (at most 255), the first of several that came off.
pub const STATUS_EMERGENCY_CHECK: u8 = 28;
/// The state of a feed that is a link to a neighbouring facility: it is lost, and alert data may
/// be affected (OA-DSP-197, JO 7110.65BB 13-1-15). One status for each lost link; `subject` counts
/// them from 0.
pub const STATUS_LINK_LOST: u8 = 29;
/// Entry records the audit chain did not take and no one waited for: a refusal, the late refusal of
/// an entry recorded as accepted, a command taken at once, or an expired take (OA-AUDIT-018).
/// `subject` 0, the text gives the next step and
/// the count since the session began. Written only while the count is not zero, so a frame from a
/// session that lost none is the bytes it always was.
pub const STATUS_ENTRY_NOT_AUDITED: u8 = 30;
/// What the exchange with a neighbouring facility has for the controller, two minutes from when it
/// came (OA-IFC-036): the newest four, `subject` counting them from 0, or the newest three and how
/// many more. Written only while one stands.
pub const STATUS_NEIGHBOUR_NOTICE: u8 = 31;
/// The sectors of this scope that are on the legacy system, in a switch-over session: all of the
/// config's where the frame does not say which the scope holds. Required.
pub const STATUS_SOURCE: u8 = 32;

/// `StatusRecord::next_step`: the text states no next step.
pub const STEP_NONE: u8 = 0;
/// The controller reports to the technician.
pub const STEP_REPORT_TO_TECHNICIAN: u8 = 1;

/// One standing status. Section 4.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusRecord {
    /// The place in the engine's ranking of the statuses, 0 first.
    pub rank: u16,
    pub kind: u8,
    /// Which net, feed or notice of the kind this is.
    pub subject: u8,
    pub flags: u8,
    pub next_step: u8,
    pub msg: u16,
    pub text: Text,
}

/// `ListRow::state` when the engine does not provide the list in this run (the list has no source
/// in the profile): the one row of the list says so, and no other row of it follows.
pub const LIST_STATE_NOT_PROVIDED: u8 = 0xFF;

/// `ListRow::list` values.
pub const LIST_HOLD: u8 = 1;
pub const LIST_SECTOR: u8 = 2;
pub const LIST_SIGN_IN: u8 = 3;
pub const LIST_SUA: u8 = 4;
pub const LIST_POINTOUT: u8 = 5;
pub const LIST_QUARANTINED: u8 = 6;
pub const LIST_COAST: u8 = 7;

/// One row of one list. Section 5. What `ident`, `other`, `state`, `time_ns` and `number` mean
/// depends on `list`; the specification gives each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListRow {
    pub list: u8,
    pub state: u8,
    pub ident: [u8; 8],
    pub other: [u8; 8],
    pub time_ns: i64,
    pub number: i32,
    pub msg: u16,
    pub text: Text,
}

/// `EntryResult::state` values.
pub const ENTRY_RECORDING: u8 = 0;
pub const ENTRY_ACCEPTED: u8 = 1;
pub const ENTRY_REFUSED: u8 = 2;
pub const ENTRY_EXPIRED: u8 = 3;
pub const ENTRY_UNDONE: u8 = 4;
pub const ENTRY_RECORDING_LATE: u8 = 5;
pub const ENTRY_NOT_RECORDED: u8 = 6;

/// `EntryResult::channel`: an entry made on the scope, numbered by the interaction layer.
pub const ENTRY_CHANNEL_SCOPE: u8 = 0;
/// An entry made on the operator console, numbered by the console's command ordinal.
pub const ENTRY_CHANNEL_CONSOLE: u8 = 1;

/// What became of one controller entry. Section 6.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntryResult {
    /// The entry's number within its channel.
    pub entry_seq: u64,
    pub channel: u8,
    pub state: u8,
    pub next_step: u8,
    pub msg: u16,
    pub text: Text,
}

/// `RouteRecord::eta_state`: the engine states no estimate.
pub const ETA_NOT_PROVIDED: u8 = 0;
/// The estimate is stated.
pub const ETA_STATED: u8 = 1;
/// The estimate is stated by a degraded model (the engine's own `Degraded` availability).
pub const ETA_DEGRADED: u8 = 2;

/// One point of a route as the engine holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoutePoint {
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// The fix name, ASCII, zero padded.
    pub ident: [u8; 8],
}

/// The route and estimate of one flight. Section 7. The points are in
/// [`PresentationFrame::route_points`], `point_count` of them from `first_point`; on the wire they
/// follow the record's fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouteRecord {
    /// The address of the flight's plan, 0 for none.
    pub key: u32,
    pub gufi: [u8; 16],
    pub eta_state: u8,
    /// The estimate, nanoseconds since the Unix epoch; 0 when eta_state is [`ETA_NOT_PROVIDED`].
    pub eta_ns: i64,
    /// The fix the estimate is for, ASCII, zero padded.
    pub eta_fix: [u8; 8],
    /// The points the route has; more than `point_count` when the frame holds a part of it.
    pub total_points: u16,
    pub first_point: u32,
    pub point_count: u16,
}

/// Most vertices an inhibit area has.
pub const INHIBIT_VERTICES_MAX: usize = 32;
/// Most inhibit areas a frame holds: the engine's own table of inhibitions.
pub const INHIBIT_AREAS_MAX: usize = 64;

/// One inhibition in force with an area. Section 8 (minor 1). The vertices are in
/// [`PresentationFrame::inhibit_points`], `vertex_count` of them from `first_vertex`; on the wire
/// they follow the record's fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InhibitArea {
    /// The net the inhibition is on, by the status kinds' `subject` numbering.
    pub net: u8,
    /// The start and end of the inhibition, nanoseconds since the Unix epoch; `i64::MAX` when it
    /// has no end.
    pub start_ns: i64,
    pub end_ns: i64,
    pub first_vertex: u32,
    pub vertex_count: u8,
    /// The label the scope writes at the area, with the principal and reason.
    pub label: Text,
}

/// `PictureFacts::flags`: the picture is the raw positions of a tracker that failed.
pub const FACT_RAW_PICTURE: u32 = 1;
/// The engine published the surveillance picture (it is clear when a mode withholds it).
pub const FACT_SURVEILLANCE: u32 = 2;
/// The engine draws first reports of aircraft the tracker has not confirmed.
pub const FACT_FIRST_REPORTS: u32 = 4;
/// The profile draws a scope: the coast list and the status area are published.
pub const FACT_SCOPE: u32 = 8;
/// The terrain net runs: its frame is published, with or without open alerts.
pub const FACT_TERRAIN: u32 = 16;

/// `PictureFacts::newest_track_ns` when there has been no track update.
pub const NO_TRACK_TIME: i64 = i64::MIN;

/// What a picture needs that no record carries. Section 9 (minor 1), one record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PictureFacts {
    /// The time of the newest track update, or [`NO_TRACK_TIME`].
    pub newest_track_ns: i64,
    /// The age at which the engine judges the picture frozen, nanoseconds.
    pub frozen_limit_ns: i64,
    /// `FACT_*` bits.
    pub flags: u32,
    /// Terrain alerts the engine's open table refused, by grade.
    pub terrain_refused_caution: u32,
    pub terrain_refused_warning: u32,
}

/// `Overlay::kind`: one ring of an active special use area. `id` the area's identifier, `e` its
/// index; the vertices are the ring's.
pub const OVERLAY_SUA_RING: u8 = 1;
/// One GPS interference area the position check lists: `state` its kind, `e` the most aircraft
/// inside one window; the four vertices are the corners of its cell, south-west first.
pub const OVERLAY_INTERFERENCE: u8 = 2;
/// One wake cue: `a`, `b` the trailing aircraft's latitude and longitude, `c`, `d` the point ahead
/// of it at the required distance; `state` bits 0 to 6 the cue's state and bit 7 set when the alert
/// is from the predicted gap alone; `e` the gap now in tenths of a nautical mile in its low 16
/// bits and the required gap in its high 16 bits.
pub const OVERLAY_WAKE_CUE: u8 = 3;
/// One converging runway ghost: `a`, `b` latitude and longitude, `e` the aircraft's address.
pub const OVERLAY_GHOST: u8 = 4;
/// One final monitor marker: `a`, `b` latitude and longitude, `e` the aircraft's address, `state`
/// the marker's severity as the engine numbers it.
pub const OVERLAY_FINAL_MARKER: u8 = 5;
/// The final monitor's state, when one is configured (the record is absent when none is): `state`
/// 1 when it is degraded, `a`, `b`, `c` the aircraft it did not evaluate because their prediction
/// is stale, their uncertainty too high, and the segment held too many.
pub const OVERLAY_FINAL_STATE: u8 = 6;
/// The ownership line of the flight the controller follows, none or one: `state` 0 for a flight
/// held, 1 for one no longer held; `id` the callsign, `other` the owner unit; `a` how the owner
/// reads (0 stated, 1 in doubt with the unit, 2 in doubt with none, 3 not stated); `b` how the
/// hand-off reads (0 in doubt, 1 none, 2 offered, 3 accepted, 4 offer refused as stale); the text
/// the unit the hand-off names, when it names one.
pub const OVERLAY_OWNERSHIP: u8 = 7;
/// One piece of the strip's track-loss row: `state` which (`STRIP_*`), the text its words, `a`
/// the count for the one that has one.
pub const OVERLAY_STRIP: u8 = 8;
/// One sector the position of this scope holds, `id` the unit.
pub const OVERLAY_HELD_SECTOR: u8 = 9;
/// Present when the sectors the position holds are known (the position may hold none): the picture
/// then counts as owned by those sectors and not by the profile's unit.
pub const OVERLAY_SECTORS_KNOWN: u8 = 10;
/// The ownership status line of a picture finished with one, drawn with the base of the picture:
/// the fields are those of [`OVERLAY_OWNERSHIP`], `a` always 0 (the owner stated) and `b` 1, 2, 3
/// or 4 (the phase of its hand-off).
pub const OVERLAY_BASE_OWNERSHIP: u8 = 11;
/// One coast track of a flight not in surveillance (JO 7110.65 5-13-8): `a`, `b` latitude and
/// longitude of its estimated position along the flight's route, `c` the seconds since the report
/// it starts from, `d` the speed in knots, `id` the callsign, `state` 1 when the route ended before
/// the distance the speed gives (the point is the route's last), the text its basis. The position is
/// an estimate; it is not a track and no safety net reads it.
pub const OVERLAY_COAST_TRACK: u8 = 12;
/// The header of the weather layer, none or one (OA-WX-016): `state` the mode in its high four bits
/// (`WX_MODE_*`), in its low two bits whether the layer holds weather (`WX_NONE`, `WX_CURRENT`,
/// `WX_STALE`) and in its next two the flags `WX_REFUSED` and `WX_OUTSIDE`; `a` the age of the
/// data in whole seconds (`i32::MIN` with none received); `b` the age past which it is stale,
/// seconds; `c` the rectangles the engine left out for want of room (this one leaves none out); `d`
/// the source points along one side of a block (0 with no rectangles); `e` the valid time of the data, seconds since the
/// epoch (0 with none received); `id` the product, `other` the source; the text its age line or
/// its notice, which a display draws as it is. No vertices.
pub const OVERLAY_WX_LAYER: u8 = 13;
/// One rectangle of weather (OA-WX-016): `state` its level, 1 to 6, or `WX_LEVEL_NO_COVERAGE`; `a`,
/// `b` the latitude and longitude of its south-west corner and `c`, `d` those of its north-east
/// corner. It follows the header of a current layer; an en route layer has levels 2, 4, 6 and
/// no coverage only. No vertices, no text.
pub const OVERLAY_WX_CELL: u8 = 14;
/// The area the weather rectangles speak for (OA-WX-018): `a`, `b` the latitude and longitude of
/// its south-west corner and `c`, `d` those of its north-east corner. One, after the header and
/// before any rectangle, of a layer that is current and not outside the grid; none otherwise. What a
/// view shows past it has no coverage, and a display marks it so. Within it, blank is air the product
/// saw but for the small gaps of OA-WX-018. No vertices, no text.
pub const OVERLAY_WX_EXTENT: u8 = 15;
/// One position of the sector config, one record each in the config's order: `a` its number from
/// 1, as an entry names it, `id` its name. Only with a sector config.
pub const OVERLAY_POSITION: u8 = 16;
/// One sector of the sector config, one record each in the config's order: `a` its number from 1,
/// as an entry names it, `id` its name, `other` the name of the position that holds it now, all
/// zero when none does; `state` its source in a switch-over session (`SOURCE_*`), else 0. Only
/// with a sector config.
pub const OVERLAY_SECTOR: u8 = 17;
/// The session is a switch-over: each sector has a source. One record, before those of the sector
/// config; none in a session that is not. No fields.
pub const OVERLAY_SWITCHOVER: u8 = 20;
/// `OVERLAY_SECTOR` `state`: the legacy system is the source of the sector.
pub const SOURCE_LEGACY: u8 = 1;
/// `OVERLAY_SECTOR` `state`: this system is the source of the sector.
pub const SOURCE_OPENATCA: u8 = 2;
/// The meter times as a whole, before their records: `a` the flights and meter fixes with a
/// scheduled time, `b` those of them the frame does not list, `c`, `d` and `e` the rows of the
/// metering publication that named no flight, named two, or contradicted the one they named, `id`
/// the age in seconds of the newest row heard, an i64 with its low byte first. A display shows the
/// age: it is all that tells of a publication gone silent.
pub const OVERLAY_METER_STATE: u8 = 18;
/// One flight at one meter fix, in the order of the fix and then of the scheduled time: `id` the
/// callsign, `e` the address, `other` the meter fix, the text the scheduling fix, `a` the scheduled
/// time there (STA) in Unix seconds, `b` it less the estimate (ETA) at the same point in seconds
/// (above zero is time to lose, [`METER_NO_ESTIMATE`] none), `c` and `d` the ages in seconds of the
/// scheduled time and of the estimate (-1 none), `state` the `METER_*` bits.
pub const OVERLAY_METER_TIME: u8 = 19;
/// `OVERLAY_METER_TIME` low two bits of `state`: whether the publication says the time is frozen.
pub const METER_FROZEN_NOT_STATED: u8 = 0;
pub const METER_NOT_FROZEN: u8 = 1;
pub const METER_FROZEN: u8 = 2;
/// The next two bits: whether the scheduling fix the times are at is the meter fix.
pub const METER_POINT_NOT_HEARD: u8 = 0;
pub const METER_POINT_IS_METER_FIX: u8 = 4;
pub const METER_POINT_IS_NOT_METER_FIX: u8 = 8;
/// The centre's metering publication has been silent longer than the engine's limit.
pub const METER_STALE: u8 = 16;
/// `OVERLAY_METER_TIME` `b` with no estimate.
pub const METER_NO_ESTIMATE: i32 = i32::MIN;
/// `OVERLAY_WX_LAYER` low two bits of `state`: none to show. None has been received, or, when the
/// header has an age, the file held cannot be drawn at this view; no rectangles follow.
pub const WX_NONE: u8 = 0;
/// The newest weather is within its limit: the rectangles follow.
pub const WX_CURRENT: u8 = 1;
/// The newest weather is past its limit: no rectangles follow, and the text says so.
pub const WX_STALE: u8 = 2;
/// `OVERLAY_WX_LAYER` `state` flag: the last file offered was refused; the layer is the last good
/// file's, if one is held, and the text says what was refused.
pub const WX_REFUSED: u8 = 4;
/// `OVERLAY_WX_LAYER` `state` flag: the window lies wholly outside the grid of the product; no
/// rectangles follow.
pub const WX_OUTSIDE: u8 = 8;
/// `OVERLAY_WX_CELL` level of a cell the product has no value for (not clear sky).
pub const WX_LEVEL_NO_COVERAGE: u8 = 7;
/// `OVERLAY_WX_LAYER` high four bits of `state`: an en route layer (levels 2, 4 and 6).
pub const WX_MODE_EN_ROUTE: u8 = 1;
/// A terminal layer (levels 1 to 6).
pub const WX_MODE_TERMINAL: u8 = 2;
/// Most weather rectangles a frame holds. A decoder refuses a frame with more.
pub const WX_CELLS_MAX: usize = 8192;

/// `OVERLAY_STRIP` pieces. One record each, except the names, which are one record a name, in the
/// order the engine ranks them.
pub const STRIP_ALT_NAME: u8 = 1;
pub const STRIP_ROUTE_RAISED_NAME: u8 = 2;
pub const STRIP_ROUTE_CHANGED_NAME: u8 = 3;
/// `a` is the count of flights the route check put off.
pub const STRIP_ROUTE_PUT_OFF: u8 = 4;
pub const STRIP_HOLDS: u8 = 5;
pub const STRIP_NO_CODE: u8 = 6;
pub const STRIP_CRDA: u8 = 7;
pub const STRIP_WAKE: u8 = 8;
/// The alert controls in force, for the right of the mode row.
pub const STRIP_CONTROLS: u8 = 9;

/// Most vertices an overlay holds.
pub const OVERLAY_POINTS_MAX: usize = 4096;

/// One mark, outline or notice of the picture. Section 10 (minor 1). What `state`, `a` to `e`, `id`,
/// `other` and the text mean depends on `kind`; the specification gives each. The vertices are in
/// [`PresentationFrame::overlay_points`], `point_count` of them from `first_point`; on the wire they
/// follow the record's fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    pub kind: u8,
    pub state: u8,
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
    pub e: u32,
    pub id: [u8; 8],
    pub other: [u8; 8],
    pub first_point: u32,
    pub point_count: u16,
    pub text: Text,
}

/// `AuralEvent::kind`: the conflict alert sounds.
pub const AURAL_CONFLICT_ALERT: u8 = 1;
/// The terrain warning (MSAW) sounds.
pub const AURAL_TERRAIN: u8 = 2;
/// The Mode C intruder alert sounds.
pub const AURAL_MODE_C_INTRUDER: u8 = 3;
/// An emergency code or ADS-B emergency status (7400, 7500, 7600, 7700) sounds
/// (`docs/design/AURAL_ALERTS.md`); the event's net is [`NET_EMERGENCY_CODE`] and its grade 0.
pub const AURAL_EMERGENCY_CODE: u8 = 4;

/// `AuralEvent::phase`: the sound starts in this frame.
pub const AURAL_START: u8 = 0;
/// The sound started in an earlier frame and is still due.
pub const AURAL_CONTINUING: u8 = 1;
/// The sound stops in this frame, for the reason in `stop_reason`. A stop is written once.
pub const AURAL_STOP: u8 = 2;
/// The sound goes on and the grade rose in this frame: the sound of the new grade is due.
pub const AURAL_RAISED: u8 = 3;

/// `AuralEvent::stop_reason`: the event does not stop in this frame.
pub const AURAL_NO_STOP: u8 = 0;
/// The controller acted on the alert: a pair suppression, or an inhibit of the aircraft, that the
/// engine accepted and recorded.
pub const AURAL_STOP_ACKNOWLEDGED: u8 = 1;
/// The alert closed.
pub const AURAL_STOP_ALERT_CLOSED: u8 = 2;
/// The pair is diverging (`oa_ca::grade::pair_diverging`): the alert stays open and is silent.
pub const AURAL_STOP_DIVERGING: u8 = 3;

/// One aural alert event: the sound the engine says is due for an open alert, or has stopped.
/// Section 11 (minor 2). The engine decides when a sound starts, goes on and stops; a display only
/// plays it, in whatever sound it has. The alert is named by the same identity the alert section
/// gives it (`net`, `key_a`, `key_b`, `key_c` and `alert_start_ns`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuralEvent {
    /// `AURAL_*` kind of sound.
    pub kind: u8,
    /// The net of the alert (`NET_*`).
    pub net: u8,
    pub key_a: u32,
    pub key_b: u32,
    pub key_c: u32,
    /// The start of the alert, as its alert record gives it.
    pub alert_start_ns: i64,
    /// The alert's grade, as its alert record gives it: 0 for a net without grades, else 1 to 3.
    pub grade: u8,
    /// `AURAL_START`, `AURAL_CONTINUING`, `AURAL_STOP` or `AURAL_RAISED`.
    pub phase: u8,
    /// `AURAL_NO_STOP` unless `phase` is [`AURAL_STOP`], else `AURAL_STOP_*`.
    pub stop_reason: u8,
    /// The engine time of the update in which this sound started, which is the start of the event.
    pub start_ns: i64,
}

/// One text detail of an emergency: empty with `at_ns` `i64::MIN` while not obtained.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmergencyText {
    pub at_ns: i64,
    /// The position that stated it.
    pub by: [u8; 8],
    pub text: Text,
}

/// One number detail of an emergency: [`NOT_OBTAINED`] with `at_ns` `i64::MIN` while not obtained.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmergencyNumber {
    pub value: u32,
    pub at_ns: i64,
    pub by: [u8; 8],
}

/// One emergency a controller has marked and not ended. Section 13 (minor 3), in the order of the
/// marks' numbers.
// A7.2: cold struct, size guard waived; at most 32 in a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmergencyRecord {
    pub id: u32,
    /// `EMERGENCY_*` bits.
    pub flags: u8,
    /// The track the aircraft is, with [`EMERGENCY_ON_TRACK`]; without it the one track it may
    /// be, for a controller to move the mark to, else 0.
    pub key: u32,
    /// The `key_a` of the net 10 alert that stands for this emergency.
    pub alert_key: u32,
    /// The flight, all zero without [`EMERGENCY_OF_FLIGHT`].
    pub gufi: [u8; 16],
    pub callsign: [u8; 8],
    /// The position that marked it, and when.
    pub marked_by: [u8; 8],
    pub marked_ns: i64,
    /// The last position of the aircraft and its time, with [`EMERGENCY_HAS_POSITION`].
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub position_ns: i64,
    /// The altitude there, feet.
    pub alt_ft: i32,
    /// With [`EMERGENCY_LABEL_CHANGED`], the callsign before the change; else zero.
    pub was: [u8; 8],
    /// When the aircraft was found on a track again, until checked; else `i64::MIN`.
    pub found_ns: i64,
    /// With no track, the live tracks that have the aircraft's address or flight, none of which
    /// could be taken for it.
    pub possible: u8,
    /// With [`EMERGENCY_VOICE_DUE`], the facility a flight of the mark is handed to; else zero.
    pub to: [u8; 8],
    /// With [`EMERGENCY_VOICE_DUE`], the callsign of that flight, which is the one to pass,
    /// whatever `callsign` now says; else zero.
    pub pass: [u8; 8],
    /// How many more flights of the mark are still to be passed.
    pub more_passes: u8,
    /// With no flight, how many flight plans have the name entered, none said to be it; else 0.
    pub plans: u8,
    /// The aircraft type, as a controller stated it, else as the flight has it (`by` zero and
    /// `at_ns` `i64::MIN`).
    pub aircraft_type: EmergencyText,
    pub nature: EmergencyText,
    pub wishes: EmergencyText,
    /// Fuel remaining as stated, minutes; not counted down.
    pub fuel_minutes: EmergencyNumber,
    pub persons: EmergencyNumber,
}

/// One presentation frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresentationFrame {
    pub header: Header,
    pub tracks: Vec<TrackRecord>,
    pub flights: Vec<FlightRecord>,
    pub alerts: Vec<AlertRecord>,
    pub statuses: Vec<StatusRecord>,
    pub lists: Vec<ListRow>,
    pub entries: Vec<EntryResult>,
    pub routes: Vec<RouteRecord>,
    pub route_points: Vec<RoutePoint>,
    /// The trail positions of the tracks, newest first, `trail_len` from each `first_trail`.
    pub trail_points: Vec<TrailPoint>,
    pub inhibits: Vec<InhibitArea>,
    pub inhibit_points: Vec<TrailPoint>,
    pub facts: Option<PictureFacts>,
    pub overlays: Vec<Overlay>,
    pub overlay_points: Vec<TrailPoint>,
    /// The aural alert events (minor 2): the sounds due in this frame and those that stop in it.
    pub aural: Vec<AuralEvent>,
    /// The marked emergencies (minor 3).
    pub emergencies: Vec<EmergencyRecord>,
}

impl PresentationFrame {
    /// An empty frame with room for the given record counts, so a frame built into it allocates
    /// nothing while it stays within them.
    pub fn with_capacity(c: Capacity) -> Self {
        Self {
            header: Header::default(),
            tracks: Vec::with_capacity(c.tracks),
            flights: Vec::with_capacity(c.flights),
            alerts: Vec::with_capacity(c.alerts),
            statuses: Vec::with_capacity(c.statuses),
            lists: Vec::with_capacity(c.lists),
            entries: Vec::with_capacity(c.entries),
            routes: Vec::with_capacity(c.routes),
            route_points: Vec::with_capacity(c.route_points),
            trail_points: Vec::with_capacity(c.trail_points),
            inhibits: Vec::with_capacity(c.inhibits),
            inhibit_points: Vec::with_capacity(c.inhibits.saturating_mul(INHIBIT_VERTICES_MAX)),
            facts: None,
            overlays: Vec::with_capacity(c.overlays),
            overlay_points: Vec::with_capacity(c.overlay_points),
            aural: Vec::with_capacity(c.aural),
            // Reserved by the first mark: a session with none reserves nothing.
            emergencies: Vec::new(),
        }
    }

    /// Empties every section and keeps its room.
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.flights.clear();
        self.alerts.clear();
        self.statuses.clear();
        self.lists.clear();
        self.entries.clear();
        self.routes.clear();
        self.route_points.clear();
        self.trail_points.clear();
        self.inhibits.clear();
        self.inhibit_points.clear();
        self.facts = None;
        self.overlays.clear();
        self.overlay_points.clear();
        self.aural.clear();
        self.emergencies.clear();
    }
}

/// Record counts a frame is given room for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capacity {
    pub tracks: usize,
    pub flights: usize,
    pub alerts: usize,
    pub statuses: usize,
    pub lists: usize,
    pub entries: usize,
    pub routes: usize,
    pub route_points: usize,
    pub trail_points: usize,
    pub inhibits: usize,
    pub overlays: usize,
    pub overlay_points: usize,
    pub aural: usize,
}

impl Capacity {
    /// The most bytes a frame within these counts encodes to: every record at its longest.
    pub const fn max_encoded_len(&self) -> usize {
        crate::wire::HEADER_LEN
            + 10 * (crate::wire::SECTION_HEADER_LEN + 4)
            + self.tracks * crate::wire::TRACK_MAX
            + self.flights * crate::wire::FLIGHT_MAX
            + self.alerts * crate::wire::ALERT_MAX
            + self.statuses * crate::wire::STATUS_MAX
            + self.lists * crate::wire::LIST_MAX
            + self.entries * crate::wire::ENTRY_MAX
            + self.routes * (crate::wire::RECORD_PREFIX_LEN + crate::wire::ROUTE_FIELDS)
            + self.route_points * crate::wire::ROUTE_POINT_LEN
            + self.trail_points * crate::wire::TRAIL_POINT_LEN
            + self.inhibits * crate::wire::INHIBIT_MAX
            + crate::wire::FACTS_MAX
            + self.overlays * crate::wire::OVERLAY_MAX
            + self.overlay_points * crate::wire::TRAIL_POINT_LEN
            + crate::wire::SECTION_HEADER_LEN
            + 4
            + self.aural * crate::wire::AURAL_MAX
    }
}
