//! Live traffic (**core**, B1, B2): a pure function from a set of displayed targets and a
//! projection to display-list commands, appended to the list the static map built. Nothing here
//! reads a clock or a file, and the crate does not know the tracker: the shell turns tracker rows
//! into [`Target`]s (SCOPE design principle 9, RULESET D3).
//!
//! Every public item of this module is core. Nothing allocates after [`targets_new`] and
//! [`crate::core::list::list_new`] (C1, C5): the data block text is written into a stack
//! [`crate::core::text::TextBuf`], and the display list's own tables have their capacity from the start.
//!
//! # Symbols
//!
//! Plain, and never carried by colour alone. Sizes are pixels; every colour is a palette entry.
//!
//! | state                  | drawing                                                          |
//! |------------------------|------------------------------------------------------------------|
//! | tracking               | 8 px square outline and a centre dot, [`palette::TARGET`]            |
//! | coasting               | the square with an X through it; data block tag `CST`            |
//! | uncertain              | a 12 px diamond and a centre dot, and the 95% radius drawn as a circle of true scale; tag `UNC` (and `R95?` when the radius is unknown or cannot be drawn) |
//! | coasting and uncertain | the diamond with an X through it, the circle; tags `CST UNC`     |
//! | reacquired             | any of the above plus a 9 px radius circle in [`palette::ALERT`] for [`TrafficStyle::reacquired_s`] seconds after the reacquisition; tag `REACQ` |
//! | callsign conflict      | the hex address in place of the callsign and the tag `CS?` ([`T_CS_CONFLICT`]) |
//! | emergency code        | the observed Mode 3/A 7500, 7600, 7700 or 7400: the word `HIJK`, `RDOF`, `EMRG` or `LLNK` in [`palette::ALERT`], right-aligned beside the symbol at every block detail level; counted in [`TrafficStats::emergency_tracks`]. In a same-time code conflict that includes one of them, the word with `?`. The same words for an emergency the engine states beyond the aircraft's own code (the ADS-B status), by [`BlockEmergency`] |
//! | radar disagreement     | the track is retained, with the data block tag `RADAR?`; neither source is declared correct |
//! | move unconfirmed      | the track is retained, with the data block tag `MOV?` ([`T_MOVE_UNCONFIRMED`]) |
//! | identity unconfirmed  | the track is retained, with the data block tag `ID?` ([`T_IDENTITY_UNCONFIRMED`]) |
//! | two aircraft possible | two radars report different codes on a radar-only track; the data block tag `2AC?` ([`T_TWO_AIRCRAFT`]), in the block's ink |
//! | flight plan in doubt  | a flight plan claims the aircraft but is not shown; the data block tag `FP?` ([`T_FLIGHT_PLAN_DOUBT`], set by the block policy, never by a target) |
//! | low quality           | the track is retained, with the data block tag `LQ` ([`T_LOW_QUALITY`]) |
//! | ground state          | the data block tag `GND` (on the ground) or `GND?` (not known) ([`T_ON_GROUND`], [`T_GROUND_UNKNOWN`]) |
//! | conflict alert inhibited | a controller suppressed conflict alert for a pair this aircraft is in: the tag `CI` on both blocks ([`T_CA_INHIBITED`], set by the shell) |
//! | radius held to the cap | conflict alert held the aircraft's 95 % radius to its cap: the tag `RCAP` ([`T_R95_CLAMPED`], set by the shell) |
//! | measurement old       | the newest measurement is [`MEAS_OLD_S`] seconds old or more: the tag `OLD nn` (whole seconds, `OLD 99+` from 100 s) ([`T_MEASUREMENT_OLD`], [`Target::meas_age_s`]) |
//! | measurement age unknown | the measurement time is missing, later than the frame or not computable: the tag `OLD?` ([`T_MEASUREMENT_AGE_UNKNOWN`]) |
//!
//! Every target also has a velocity leader (a line from the symbol along the ground track, as long
//! as the target flies in [`TrafficStyle::vector_min`] minutes, absent without a velocity), a
//! history trail of small [`palette::DIM_TEXT`] dots at the last [`TrafficStyle::trail_n`] positions,
//! and a data block at a fixed offset: line 1 the callsign (the hex address without one, or with
//! two callsigns heard for the address at one instant), line 2 the altitude in hundreds of feet,
//! rounded down (never above the measured altitude) and the vertical trend, then the state tags when
//! there are any, in the order `CST OLD UNC CS? RADAR? MOV? ID? 2AC? FP? LQ GND GND? CI DUP R95? REACQ` (on a
//! row of their own, so that a block that has to be shortened keeps the callsign, the altitude and
//! the tags), then line 3, the computer ID ([`cid_of`], three characters, fixed for the life of
//! the track) and the ground speed in whole knots, three digits (`K7M 486`, `---` when absent),
//! then the Mode A code when one was observed. The trend is an up arrow from +500 ft/min, a down arrow from -500
//! ft/min, nothing between, and `?` when the rate is unknown.
//!
//! An altitude-only block is the altitude and trend and, when any is active, a tag line of the
//! doubt tags ([`DOUBT_FLAGS`]: everything but `CS?` and `REACQ`). A symbol-only block is that tag
//! line alone, or nothing when no doubt is active. No block level drops a doubt tag; only the placer
//! does, for an aircraft in an alert, and then ends the block in [`MORE_MARK`] (OA-DSP-085).
//!
//! A target with an alert has a red tag at the top left of its data block, a row above line 1: `CA`
//! for a conflict alert, `LA` for a terrain warning, `ALT` for an altitude deviation, `RTE` for a route deviation,
//! `SUA` for special use airspace ([`BlockAlertMark`], [`build_traffic_marked`]).
//! The block's own colour does not change. An unacknowledged tag flashes, with [`Flash`] the
//! frame's phase; an acknowledged one is solid, and a static frame draws every tag solid.
//!
//! Data blocks are placed at one fixed offset from the symbol.
// TODO(LS-401): automatic data block placement without overlap in holding and on final (M8);
// until then blocks of close targets overlap.
//!
//! # Capacity, and what is never silent
//!
//! A [`TargetSet`] has a fixed capacity. A push past it is refused, counted ([`targets_refused`])
//! and answered with [`TrafficError::Full`]; a target that is not valid (a position off the globe,
//! a trail longer than [`MAX_TRAIL`], unknown flag bits) is refused the same way
//! ([`TrafficError::Malformed`], [`targets_malformed`]). Nothing is truncated silently. The frame
//! then carries `TARGETS NOT DRAWN: N` (and `TARGETS MALFORMED: N`) in the alert colour at the
//! bottom left. A target whose position is off the map area (or under the legend strip) is counted
//! in [`TrafficStats::off_screen`], as a scope does at its edge. Every part of a target that could
//! not be drawn (a leader, a 95% circle, a history dot, a text) is counted in [`TrafficStats`] by
//! reason; [`traffic_loss`] sums the ones that are work lost (E6, G6).
//!
//! The set's columns are private, so every target in it went through [`targets_push`] and has
//! the same number of entries in every column: no default stands in for a missing column.

use crate::core::eram::Look;
use crate::core::list::{
    check_limit, push_circle, push_line, push_rect, push_spare_text, push_text, DisplayError,
    DisplayList, ListCaps, ALIGN_CENTRE, ALIGN_LEFT, ALIGN_RIGHT, MAX_LIST_ROWS,
    MAX_LIST_TEXT_BYTES,
};
use crate::core::palette;
use crate::core::project::{project, Projection};
use crate::core::text::{
    text_clear, text_clipped, text_drop_leading_zero, text_is_empty, text_new, text_push_arrow,
    text_push_char, text_push_dec, text_push_hex, text_push_str, text_str, TextBuf,
};
use oa_geo::{Ellipsoid, LatLon};
use std::fmt;

/// Layers of the traffic, between the map and the legend strip.
pub const LAYER_TRAIL: u8 = 7;
pub const LAYER_LEADER: u8 = 8;
pub const LAYER_SYMBOL: u8 = 9;
pub const LAYER_BLOCK: u8 = 10;
/// The emergency word beside the symbol. Its own text layer: the shell's block placement moves and
/// hides the rows of [`LAYER_BLOCK`], and must never move or hide this one.
pub const LAYER_EMERGENCY: u8 = 9;

/// Mode 3/A hijack code (octal 7500), shown as [`EMERGENCY_HIJACK`].
pub const SQUAWK_HIJACK: u16 = 0o7500;
/// Mode 3/A radio failure code (octal 7600), shown as [`EMERGENCY_RADIO`].
pub const SQUAWK_RADIO_FAILURE: u16 = 0o7600;
/// Mode 3/A general emergency code (octal 7700), shown as [`EMERGENCY_GENERAL`].
pub const SQUAWK_EMERGENCY: u16 = 0o7700;
/// Mode 3/A code of a UAS that lost its control link (octal 7400), shown as [`EMERGENCY_LINK`].
pub const SQUAWK_UAS_LOST_LINK: u16 = 0o7400;
/// Not codes a transponder sends (above 7777): a general emergency beside a radio failure, or
/// beside a lost link, shown as [`EMERGENCY_GENERAL_RADIO`] and [`EMERGENCY_GENERAL_LINK`].
pub const SQUAWK_GENERAL_AND_RADIO: u16 = 0o17600;
pub const SQUAWK_GENERAL_AND_LINK: u16 = 0o17400;
pub const EMERGENCY_GENERAL_RADIO: &str = "EM RF";
pub const EMERGENCY_GENERAL_LINK: &str = "EM LL";
/// The words drawn for the four emergency codes.
pub const EMERGENCY_LINK: &str = "LLNK";
pub const EMERGENCY_HIJACK: &str = "HIJK";
pub const EMERGENCY_RADIO: &str = "RDOF";
pub const EMERGENCY_GENERAL: &str = "EMRG";
/// The words for a same-time conflict among codes one of which is an emergency code: the word,
/// then `?`, because which code is true is not known.
pub const EMERGENCY_HIJACK_CONFLICT: &str = "HIJK?";
pub const EMERGENCY_RADIO_CONFLICT: &str = "RDOF?";
pub const EMERGENCY_GENERAL_CONFLICT: &str = "EMRG?";
pub const EMERGENCY_LINK_CONFLICT: &str = "LLNK?";

/// Most history positions a target carries.
pub const MAX_TRAIL: usize = 16;
/// Absent altitude. A real altitude is always above this: the shell clamps real values to
/// `NO_ALT + 1` and counts the clamp, so the sentinel cannot be reached from data.
pub const NO_ALT: i32 = i32::MIN;
/// Absent ground speed or track.
pub const NO_U16: u16 = u16::MAX;
/// Absent reacquisition: the target has not been reacquired lately. A real age is always below
/// this: the shell limits the window to [`MAX_REACQ_AGE_S`].
pub const NO_REACQ: u16 = u16::MAX;
/// No source-observed Mode 3/A code.
pub const NO_IDENT: u16 = u16::MAX;
/// No source time for a Mode 3/A code.
pub const NO_IDENT_NS: i64 = i64::MIN;
pub const IDENT_UNKNOWN: u8 = 0;
pub const IDENT_OBSERVED: u8 = 1;
pub const IDENT_CONFLICT: u8 = 2;
/// Largest real reacquisition age, seconds (one below the sentinel).
pub const MAX_REACQ_AGE_S: u16 = NO_REACQ - 1;

/// Absent vertical rate. A real rate is always above this: the shell clamps real values to
/// `-i16::MAX ..= i16::MAX`, so the sentinel cannot be reached from data.
pub const NO_VRATE: i16 = i16::MIN;
/// A climb or descent is shown from this rate, feet per minute (an arrow at or beyond it).
pub const TREND_FPM: i16 = 500;

/// [`Target::flags`]: the track is coasting.
pub const T_COAST: u16 = 1;
/// The position is uncertain (its 95% radius is over the tracker's limit).
pub const T_UNCERTAIN: u16 = 2;
/// Two different callsigns were heard for this address at the same instant: the callsign is not
/// shown (it would be a choice by sort order, E6) and the data block says so.
pub const T_CS_CONFLICT: u16 = 4;
/// A radar plot contradicted the address's track; the display preserves the track and marks the disagreement.
pub const T_RADAR_DISAGREES: u16 = 8;
/// The track's last position moved further than its prediction allows and no second report has
/// confirmed it yet; tag `MOV?`.
pub const T_MOVE_UNCONFIRMED: u16 = 16;
/// The track's key is a radar handle without a confirmed aircraft address; tag `ID?`.
pub const T_IDENTITY_UNCONFIRMED: u16 = 32;
/// The latest report applied to the track fails the 14 CFR 91.227 bar; tag `LQ`.
pub const T_LOW_QUALITY: u16 = 64;
/// The aircraft is reported on the ground; tag `GND`.
pub const T_ON_GROUND: u16 = 128;
/// Whether the aircraft is on the ground is not known; tag `GND?`.
pub const T_GROUND_UNKNOWN: u16 = 256;
/// A flight plan claims this aircraft but is not shown (the address is claimed by several flights,
/// the plan's identity is not corroborated, or the lookup was refused); tag `FP?`. Unlike the
/// bits above it is not part of a target's own flags, which are a wire format of nine bits: the
/// block policy carries it ([`TrafficBlockPolicy::flight_plan_in_doubt`]) and [`policy_flags`]
/// sets it for drawing. A target that carries it is refused as an unknown bit.
pub const T_FLIGHT_PLAN_DOUBT: u16 = 512;
/// Another track in the same frame squawks the same discrete code, observed within
/// [`DUP_MAX_AGE_S`]; tag `DUP`. Like [`T_FLIGHT_PLAN_DOUBT`] it is not part of a target's own
/// flags: the set works it out from the codes it holds ([`targets_push`]), the build sets it for
/// drawing, and a target that carries it is refused as an unknown bit. It changes no track's
/// association; the tracker never sees it.
pub const T_DUPLICATE_CODE: u16 = 8192;
/// A Mode 3/A code older than this, seconds, does not count toward a duplicate (GUESS: the
/// measurement-old boundary).
pub const DUP_MAX_AGE_S: u32 = 30;
/// The newest contributing measurement is [`MEAS_OLD_S`] seconds old or more; tag `OLD nn`. The
/// age is [`Target::meas_age_s`]. Not the tracker's coast state (`CST`): the boundary is fixed and
/// does not depend on the profile.
pub const T_MEASUREMENT_OLD: u16 = 1024;
/// The age of the newest measurement is not known (no measurement time, one later than the frame,
/// or an age that cannot be computed); tag `OLD?`. Never read as fresh.
pub const T_MEASUREMENT_AGE_UNKNOWN: u16 = 2048;
/// Conflict alert is inhibited for a pair this aircraft is in (a controller suppression in force);
/// tag `CI`. Set on both aircraft of the pair by the shell, never by a target's own report, so a
/// suppressed pair is never invisible.
pub const T_CA_INHIBITED: u16 = 4096;
/// Two radars report different transponder codes on this radar-only track, so it may be two
/// close aircraft (the tracker's `O_CODE_CONFLICT`); tag `2AC?`. A target's own flag, shown in
/// the block's ink, never red (red is alert only). It changes no position or association. The
/// text `2AC?` is our own choice, a placeholder like `DUP`: no FAA document gives one.
pub const T_TWO_AIRCRAFT: u16 = 16384;
/// Conflict alert held this aircraft's 95 % radius to its cap (the track's own radius is larger or
/// was unusable); tag `RCAP`. Set by the shell (`targets_mark`) from the conflict alert's cycle,
/// never by a target's own report, so a target that carries it is refused as an unknown bit
/// (OA-CA-004).
pub const T_R95_CLAMPED: u16 = 32768;
/// A measurement this old, whole seconds, is shown as old.
pub const MEAS_OLD_S: u16 = 30;
/// [`Target::meas_age_s`] when the age is 100 s or more: the tag reads `99+`.
pub const MEAS_AGE_99_PLUS: u16 = 100;
/// Every flag bit a target may carry; a target with another bit is refused.
/// Bits 1 to 256 (the nine flags, none missing), the two measurement-age flags, 1024 and 2048, and
/// the two-aircraft flag, 16384; not bit 512 (`FP?`, the policy's). Written as one number: the flags are disjoint bits, so a
/// computed union could not be told from a different operator on it. A test pins every bit.
const FLAGS_KNOWN: u16 = 0x5DFF;
/// The flags that are a doubt about the track itself, as opposed to its callsign: the ones the
/// short tag line of an altitude-only or symbol-only block carries.
/// Every flag bit but the callsign conflict (4): bits 1, 2, 8 to 512, the two measurement-age
/// flags, the conflict-alert inhibit (4096), the duplicate code (8192), the two-aircraft flag
/// (16384) and the radius cap (32768). One number for the same
/// reason as [`FLAGS_KNOWN`]; a test pins every bit.
pub const DOUBT_FLAGS: u16 = 0xFFFB;

/// Largest velocity vector, minutes.
pub const MAX_VECTOR_MIN: f64 = 30.0;
/// Largest number of targets one set may be given.
pub const MAX_TARGETS: usize = 1 << 20;

/// Valid position range, 1e-7 degree.
const LAT_E7_MAX: i32 = 900_000_000;
const LON_E7_MAX: i32 = 1_800_000_000;

// Geometry, in pixels.
const SQUARE_HALF: i32 = 4;
const DIAMOND_HALF: i32 = 6;
/// Maximum radius in pixels of a centered target marker (the reacquisition ring).
/// This excludes uncertainty circles, leaders and data blocks, which are separate overlays.
pub const MAX_TARGET_SYMBOL_RADIUS_PX: i32 = 9;
const REACQ_RADIUS: i32 = MAX_TARGET_SYMBOL_RADIUS_PX;
const TRAIL_HALF: i32 = 1;
/// Leader geometry, pixels. A block hangs from the end of its leader, which lies `LEADER_BASE_PX +
/// LEADER_STEP_PX * length` from the symbol's centre; the line starts `LEADER_START_PX` out, at the
/// symbol's edge. Length 1 to the east puts the block 14 px right of the symbol, where it always was.
const LEADER_BASE_PX: i32 = 6;
const LEADER_STEP_PX: i32 = 8;
const LEADER_START_PX: i32 = 8;
/// The height a block is placed by, whatever its rows: a block that gains a tag line does not move.
const BLOCK_NOMINAL_H: i32 = 60;
/// The width the declutter allows a block, and the half-size of the box it keeps clear around a
/// symbol.
const BLOCK_NOMINAL_W: i32 = 60;
const SYMBOL_CLEAR_PX: i32 = 10;
/// The data block's text size today, pixels: the base a position profile may only raise.
pub const BLOCK_SIZE: u8 = 10;
const BLOCK_PITCH: i32 = 14;
/// The character a block of unknown ownership carries after its first line.
pub const UNKNOWN_OWNER_MARK: u8 = b'*';
/// Largest block text size a style accepts, pixels.
pub const MAX_BLOCK_PX: u8 = 100;

/// Line pitch of a block of text size `px`: 14 at 10, scaled by 7/5 and rounded down.
pub const fn block_pitch(px: u8) -> i32 {
    px as i32 * BLOCK_PITCH / BLOCK_SIZE as i32
}
/// The box a block is placed by, side lengths: 60 at 10, scaled in proportion.
const fn nominal(len: i32, px: u8) -> i32 {
    len * px as i32 / BLOCK_SIZE as i32
}
/// The emergency word sits left of the symbol, right-aligned, clear of the block on its right.
const EMERGENCY_DX: i32 = 14;
const EMERGENCY_DY: i32 = -5;
/// Text rows beyond the block's: the emergency word.
const EMERGENCY_LINES: usize = 1;
pub const NOTICE_SIZE: u8 = 12;
const NOTICE_X: i32 = 8;
/// The longest notice, characters: the display-full line with a 10-digit count and a 20-digit
/// capacity.
pub(crate) const NOTICE_MAX_CHARS: usize =
    NOT_DRAWN_HEAD.len() + 10 + NOT_DRAWN_MID.len() + 20 + ")".len();
const NOT_DRAWN_HEAD: &str = "TARGETS NOT DRAWN - REPORT TO TECHNICIAN: ";
const NOT_DRAWN_MID: &str = " (DISPLAY FULL AT ";
pub(crate) const NOTICE_FROM_BOTTOM: i32 = 22;
pub(crate) const NOTICE_PITCH: i32 = 14;
/// Notices a frame can carry: targets not drawn, targets malformed.
const NOTICES: usize = 2;
/// Block lines: the alert tag, then callsign, altitude, tags, ID and speed, and Mode A.
pub const MAX_BLOCK_LINES: usize = 6;
/// Text bytes one target can need: the alert tag row at most 19 (`CA!! LA ALT RTE SUA`), line 1 at
/// most 9 (a callsign and the unknown owner's mark), line 2 at most 12 (`999+`, a 3-byte arrow, `999+`
/// and that mark), the tag line at most 93 (`CST OLD 99+ UNC CS? RADAR? MOV? ID? 2AC? FP? LQ GND? CI RCAP
/// DUP R95? REACQ ADR? CS2? POS? PO`), line 3 at most 8 (`K7M 999+`), and the Mode A line at most 27
/// (`MODE A 7777 AGE 4294967295s`); and, kept but not drawn for an aircraft in an alert, a 2-byte
/// [`MORE_MARK`] after each of the six and the part of the tag line about the altitude with its own, at
/// most 43 (`CST OLD 99+ RADAR? MOV? 2AC? LQ ADR? POS?`). The two limits of `OLD` and of `GND` never stand together.
const BYTES_PER_TARGET: usize = 19 + 9 + 12 + 93 + 8 + 27 + 6 * MORE_MARK.len() + 43;
const NOTICE_BYTES: usize = 96;

const fn px(n: i32) -> i32 {
    n * 16
}

/// Why a target could not be added.
// A7.2: cold struct, size guard waived (errors are rare).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrafficError {
    /// The set is at capacity; the target was refused and counted.
    Full { capacity: usize },
    /// The target is not valid (E5); it was refused and counted.
    Malformed { what: &'static str },
}

impl fmt::Display for TrafficError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrafficError::Full { capacity } => write!(
                f,
                "target set full at {capacity} targets; the target was refused and counted"
            ),
            TrafficError::Malformed { what } => {
                write!(f, "target refused and counted: {what}")
            }
        }
    }
}

impl std::error::Error for TrafficError {}

/// One displayed target. Plain data (A1).
///
/// A9 exception: `r95_m` is an `f32` in metres. It is the tracker's own output precision, it is
/// used once, to size a drawn circle that is then rounded to 1/16 pixel, and it is never state
/// that a later frame reads back, so the machine-to-machine reproducibility A9 protects is not at
/// risk. Every other column is fixed point.
// Budget: built once per target per frame to be pushed into the set (the set holds the columns, so
// this record is not itself held in quantity). 176 bytes: the 16-entry trail is 128 bytes; the
// added code/state/age carry observed Mode 3/A without claiming an old observation is current.
// A7.1: +8 bytes expose source-observed beacon identity and its age/conflict state; no code is inferred.
// A7.1: +4 bytes widen the flags to 16 bits (every tracker doubt has its own bit) and carry the
// vertical rate, so the block can show a trend or say the rate is unknown.
// The measurement age (two bytes) takes the two bytes of trailing padding: still 176.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Target {
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Altitude, feet, or [`NO_ALT`].
    pub alt_ft: i32,
    /// Aircraft address (bit 24 set for a non-ICAO one); shown as hex without a callsign.
    pub addr: u32,
    /// Age of `ident` in seconds at this row, or `u32::MAX` if unknown or unrepresentable.
    pub ident_age_s: u32,
    /// 95% horizontal position radius, metres; NaN or not positive when unknown.
    pub r95_m: f32,
    /// Positions before the current one, newest first; the first `trail_len` are valid.
    pub trail: [(i32, i32); MAX_TRAIL],
    /// Callsign, ASCII, NUL or space padded; all NUL when absent.
    pub callsign: [u8; 8],
    /// Ground track, 0.1 degree true in [0, 3600), or [`NO_U16`].
    pub track_ddeg: u16,
    /// Ground speed, 0.1 knot, or [`NO_U16`]. A vector needs both this and the track.
    pub gs_dkt: u16,
    /// Seconds since the track was last reacquired, or [`NO_REACQ`].
    pub reacq_age_s: u16,
    /// Last source-observed Mode 3/A code, or [`NO_IDENT`]. In [`IDENT_CONFLICT`] it is the
    /// emergency code (7500, 7600 or 7700) among the conflicting ones, or [`NO_IDENT`].
    pub ident: u16,
    /// The `T_*` bits: [`T_COAST`], [`T_UNCERTAIN`], [`T_CS_CONFLICT`], [`T_RADAR_DISAGREES`],
    /// [`T_MOVE_UNCONFIRMED`], [`T_IDENTITY_UNCONFIRMED`], [`T_LOW_QUALITY`], [`T_ON_GROUND`],
    /// [`T_GROUND_UNKNOWN`], [`T_MEASUREMENT_OLD`] and [`T_MEASUREMENT_AGE_UNKNOWN`].
    pub flags: u16,
    /// Vertical rate, feet per minute, or [`NO_VRATE`] when unknown (no altitude, or a rate the
    /// tracker does not stand behind).
    pub vrate_fpm: i16,
    pub trail_len: u8,
    /// [`IDENT_UNKNOWN`], [`IDENT_OBSERVED`] or [`IDENT_CONFLICT`].
    pub ident_state: u8,
    /// Whole seconds since the newest contributing measurement, at most [`MEAS_AGE_99_PLUS`];
    /// read only with [`T_MEASUREMENT_OLD`], else 0.
    pub meas_age_s: u16,
}
const _: () = assert!(core::mem::size_of::<Target>() == 176);

/// The targets of one frame, struct-of-arrays (A3), of fixed capacity (C1, C2). Trail positions
/// are `MAX_TRAIL` rows per target in the flat `trail_*` columns. The columns are private: the
/// only way in is [`targets_push`], so every column has one entry per target (A1.1, D4).
// A7.2: cold struct (a collection of columns), size guard waived
#[derive(Clone, Debug, PartialEq)]
pub struct TargetSet {
    capacity: usize,
    refused_full: u32,
    refused_malformed: u32,
    lat_e7: Vec<i32>,
    lon_e7: Vec<i32>,
    track_ddeg: Vec<u16>,
    gs_dkt: Vec<u16>,
    alt_ft: Vec<i32>,
    addr: Vec<u32>,
    ident: Vec<u16>,
    ident_age_s: Vec<u32>,
    ident_state: Vec<u8>,
    callsign: Vec<[u8; 8]>,
    flags: Vec<u16>,
    vrate_fpm: Vec<i16>,
    reacq_age_s: Vec<u16>,
    meas_age_s: Vec<u16>,
    r95_m: Vec<f32>,
    trail_len: Vec<u8>,
    trail_lat_e7: Vec<i32>,
    trail_lon_e7: Vec<i32>,
    /// Tracks holding each code ([`CODE_SPACE`] entries): the observed, fresh, discrete ones.
    code_count: Vec<u32>,
    /// Where each target is on the screen, kept from the build of the set (see [`ScreenCache`]).
    screen: ScreenCache,
}

/// The screen position of each target (1/16 pixel), made once when the set is built and read by
/// the later steps of the same frame instead of projecting the target again. A position is
/// read only while the set is as it was when the positions were made (`generation`) and the
/// projection is the one they were made with; otherwise the reader projects the target itself, so a
/// frame is the same with or without this.
// A7.2: cold struct (columns), size guard waived.
#[derive(Clone, Debug, Default)]
struct ScreenCache {
    x16: Vec<i32>,
    y16: Vec<i32>,
    /// Counts every change of the set's targets or their positions ([`targets_clear`],
    /// [`targets_push`], [`targets_push_at`]). Flags are not positions: [`targets_mark`] does not
    /// count.
    generation: u64,
    /// The projection and generation the positions were last made for ([`targets_seal_screen`]).
    sealed: Option<(Projection, u64)>,
}

/// A derived copy: two sets are equal when their targets are, whatever positions they carry.
impl PartialEq for ScreenCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// A screen position that was not made (the target was pushed without one): read as absent.
const NO_SCREEN: i32 = i32::MIN;

/// Codes of four octal digits.
const CODE_SPACE: usize = 0o10000;

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn targets_checkpoint(source: &TargetSet) -> Option<TargetSet> {
    let trail_capacity = source.capacity.checked_mul(MAX_TRAIL)?;
    Some(TargetSet {
        capacity: source.capacity,
        refused_full: source.refused_full,
        refused_malformed: source.refused_malformed,
        lat_e7: crate::core::checkpoint_vec(&source.lat_e7, source.capacity)?,
        lon_e7: crate::core::checkpoint_vec(&source.lon_e7, source.capacity)?,
        track_ddeg: crate::core::checkpoint_vec(&source.track_ddeg, source.capacity)?,
        gs_dkt: crate::core::checkpoint_vec(&source.gs_dkt, source.capacity)?,
        alt_ft: crate::core::checkpoint_vec(&source.alt_ft, source.capacity)?,
        addr: crate::core::checkpoint_vec(&source.addr, source.capacity)?,
        ident: crate::core::checkpoint_vec(&source.ident, source.capacity)?,
        ident_age_s: crate::core::checkpoint_vec(&source.ident_age_s, source.capacity)?,
        ident_state: crate::core::checkpoint_vec(&source.ident_state, source.capacity)?,
        callsign: crate::core::checkpoint_vec(&source.callsign, source.capacity)?,
        flags: crate::core::checkpoint_vec(&source.flags, source.capacity)?,
        vrate_fpm: crate::core::checkpoint_vec(&source.vrate_fpm, source.capacity)?,
        reacq_age_s: crate::core::checkpoint_vec(&source.reacq_age_s, source.capacity)?,
        meas_age_s: crate::core::checkpoint_vec(&source.meas_age_s, source.capacity)?,
        r95_m: crate::core::checkpoint_vec(&source.r95_m, source.capacity)?,
        trail_len: crate::core::checkpoint_vec(&source.trail_len, source.capacity)?,
        trail_lat_e7: crate::core::checkpoint_vec(&source.trail_lat_e7, trail_capacity)?,
        trail_lon_e7: crate::core::checkpoint_vec(&source.trail_lon_e7, trail_capacity)?,
        code_count: crate::core::checkpoint_vec(&source.code_count, CODE_SPACE)?,
        screen: ScreenCache {
            x16: crate::core::checkpoint_vec(&source.screen.x16, source.capacity)?,
            y16: crate::core::checkpoint_vec(&source.screen.y16, source.capacity)?,
            generation: source.screen.generation,
            sealed: source.screen.sealed,
        },
    })
}

/// Read access to the columns of a [`TargetSet`], all of one length (the number of targets), the
/// trail columns [`MAX_TRAIL`] times that. A view of plain slices; A7.2: cold struct.
#[derive(Clone, Copy, Debug)]
pub struct TargetColumns<'a> {
    pub lat_e7: &'a [i32],
    pub lon_e7: &'a [i32],
    pub track_ddeg: &'a [u16],
    pub gs_dkt: &'a [u16],
    pub alt_ft: &'a [i32],
    pub addr: &'a [u32],
    pub ident: &'a [u16],
    pub ident_age_s: &'a [u32],
    pub ident_state: &'a [u8],
    pub callsign: &'a [[u8; 8]],
    pub flags: &'a [u16],
    pub vrate_fpm: &'a [i16],
    pub reacq_age_s: &'a [u16],
    pub meas_age_s: &'a [u16],
    pub r95_m: &'a [f32],
    pub trail_len: &'a [u8],
    pub trail_lat_e7: &'a [i32],
    pub trail_lon_e7: &'a [i32],
    /// The screen position of each target, 1/16 pixel, or `i32::MIN` for a target pushed without
    /// one ([`targets_screen`] reads them only when they are current).
    pub screen_x16: &'a [i32],
    pub screen_y16: &'a [i32],
}

/// An empty set with room for `capacity` targets; the only allocation. A capacity over
/// [`MAX_TARGETS`] is refused before anything is allocated.
pub fn targets_new(capacity: usize) -> Result<TargetSet, DisplayError> {
    check_limit("targets", capacity as u128, MAX_TARGETS)?;
    let trail = capacity * MAX_TRAIL;
    Ok(TargetSet {
        capacity,
        refused_full: 0,
        refused_malformed: 0,
        lat_e7: Vec::with_capacity(capacity),
        lon_e7: Vec::with_capacity(capacity),
        track_ddeg: Vec::with_capacity(capacity),
        gs_dkt: Vec::with_capacity(capacity),
        alt_ft: Vec::with_capacity(capacity),
        addr: Vec::with_capacity(capacity),
        ident: Vec::with_capacity(capacity),
        ident_age_s: Vec::with_capacity(capacity),
        ident_state: Vec::with_capacity(capacity),
        callsign: Vec::with_capacity(capacity),
        flags: Vec::with_capacity(capacity),
        vrate_fpm: Vec::with_capacity(capacity),
        reacq_age_s: Vec::with_capacity(capacity),
        meas_age_s: Vec::with_capacity(capacity),
        r95_m: Vec::with_capacity(capacity),
        trail_len: Vec::with_capacity(capacity),
        trail_lat_e7: Vec::with_capacity(trail),
        trail_lon_e7: Vec::with_capacity(trail),
        code_count: alloc_codes(),
        screen: ScreenCache {
            x16: Vec::with_capacity(capacity),
            y16: Vec::with_capacity(capacity),
            generation: 0,
            sealed: None,
        },
    })
}

fn alloc_codes() -> Vec<u32> {
    vec![0; CODE_SPACE]
}

/// True when a target's observed code can be a duplicate: observed within [`DUP_MAX_AGE_S`], a
/// discrete code (not a code ending 00, JO 7110.66H App C 2.e; not 1200, 7500, 7600 or 7700; not
/// 1202, 1203, 1255 or 1277, which JO 7110.65BB lists among monitored codes many aircraft share).
/// The tag text `DUP` is our choice: no FAA document gives a display text for a duplicate beacon
/// code (`DA` in STARS and `DUP` in MEARTS mean a duplicate ICAO address, 7110.65BB ch 5 sec 2).
fn counts_toward_duplicate(ident: u16, state: u8, age_s: u32) -> bool {
    state == IDENT_OBSERVED
        && age_s <= DUP_MAX_AGE_S
        && ident <= 0o7777
        && ident & 0o77 != 0
        && !matches!(
            ident,
            0o1200 | 0o1202 | 0o1203 | 0o1255 | 0o1277 | 0o7500 | 0o7600 | 0o7700
        )
}

/// Where each target's data block went in the display list, by position in the target set: the
/// first text row and how many rows. Written by the traffic build as it draws, so a layout pass
/// reads the rows instead of finding them again by their coordinates. The top bit of a row count
/// says the target holds an alert, shown or in the off half of its flash ([`block_alert`]).
/// A7.2: cold struct (columns).
#[derive(Clone, Debug, Default)]
pub struct BlockSpans {
    first: Vec<u32>,
    rows: Vec<u8>,
    /// The line row of each target's leader line, `NO_LEADER` when it has none.
    leader: Vec<u32>,
    /// The targets marked `ISR`, in target order; empty, and never allocated, without a minimum
    /// below 5 NM.
    isr: Vec<IsrMark>,
    /// The marked targets whose `ISR` the last layout had no room for.
    isr_not_shown: usize,
}

/// What it takes to write one target's `ISR` once the blocks are placed (OA-DSP-181). The word is
/// no part of the block, so it moves and shortens nothing.
#[derive(Clone, Copy, Debug)]
pub struct IsrMark {
    /// The target's position in the target set.
    pub target: u32,
    /// The row of the block's tags, counted from its first row.
    pub tag_row: Option<u8>,
    /// Where the block's first line would stand, for a target with no block.
    pub anchor: (i32, i32),
    pub align: u8,
    /// The block's text size, pixels.
    pub size: u8,
    pub ink: u8,
}

impl BlockSpans {
    /// The targets marked `ISR`, in target order.
    pub fn isr_marks(&self) -> &[IsrMark] {
        &self.isr
    }

    /// The marked targets whose `ISR` is not on the frame, for the status strip.
    pub fn isr_not_shown(&self) -> usize {
        self.isr_not_shown
    }

    pub fn set_isr_not_shown(&mut self, count: usize) {
        self.isr_not_shown = count;
    }
}

/// Two spans are equal when they hold the same blocks; where a leader line is does not make them
/// different blocks.
impl PartialEq for BlockSpans {
    fn eq(&self, other: &Self) -> bool {
        self.first == other.first && self.rows == other.rows
    }
}
impl Eq for BlockSpans {}

const NO_LEADER: u32 = u32::MAX;

/// The bit of a span's row count that says the target holds an alert.
const SPAN_ALERT: u8 = 0x80;

/// Spans for up to `capacity` targets; nothing is allocated after this.
pub fn block_spans_new(capacity: usize) -> BlockSpans {
    BlockSpans {
        first: Vec::with_capacity(capacity),
        rows: Vec::with_capacity(capacity),
        leader: Vec::with_capacity(capacity),
        isr: Vec::new(),
        isr_not_shown: 0,
    }
}

/// Spans from known `(first row, row count)` pairs, one per target in order; a zero count is a
/// target with no block. For callers and tests that lay out a list they did not draw with
/// [`build_traffic_spans`].
pub fn block_spans_from_rows(rows: &[(usize, usize)]) -> BlockSpans {
    BlockSpans {
        first: rows
            .iter()
            .map(|&(first, _)| u32::try_from(first).unwrap_or(u32::MAX))
            .collect(),
        rows: rows
            .iter()
            .map(|&(_, count)| u8::try_from(count).unwrap_or(u8::MAX))
            .collect(),
        leader: vec![NO_LEADER; rows.len()],
        isr: Vec::new(),
        isr_not_shown: 0,
    }
}

/// The first text row and the row count of target `index`'s data block; `None` when the target
/// drew no block (off the map, skipped, or nothing to show).
pub fn block_span(spans: &BlockSpans, index: usize) -> Option<(usize, usize)> {
    let rows = usize::from(*spans.rows.get(index)? & !SPAN_ALERT);
    (rows > 0).then(|| (spans.first.get(index).map_or(0, |&f| f as usize), rows))
}

/// Whether the mark target `index`'s block was built from held an alert, acknowledged or not. The
/// same in both halves of the flash.
pub fn block_alert(spans: &BlockSpans, index: usize) -> bool {
    spans.rows.get(index).is_some_and(|r| r & SPAN_ALERT != 0)
}

/// The ink box of text row `row` of `list`, `[x0, y0, x1, y1]` in pixels: the bounds of its text
/// ([`font::text_block_bounds_px`]) less the 2 px clearance they include.
fn row_ink(list: &DisplayList, row: usize) -> Option<[i32; 4]> {
    let (&x, &y, &size, &align) = (
        list.texts.x.get(row)?,
        list.texts.y.get(row)?,
        list.texts.size.get(row)?,
        list.texts.align.get(row)?,
    );
    let (start, len) = (
        *list.texts.start.get(row)? as usize,
        *list.texts.len.get(row)? as usize,
    );
    let chars = list.text.get(start..start + len)?.chars().count();
    let b = crate::core::font::text_block_bounds_px(
        (x, y),
        size,
        align,
        chars,
        1,
        u32::from(size).saturating_add(2),
    );
    Some([b.x0 + 2, b.y0 + 2, b.x1 - 2, b.y1 - 2])
}

/// The measured extent of one data block, for the declutter: the width of its longest row and the
/// height of its rows, in pixels, of the target with `address`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockSize {
    pub address: u32,
    pub w: i32,
    pub h: i32,
}

/// Measures the extent of every block `spans` holds into `scratch`, for the next declutter. Draw
/// the frame once with the style's leaders, measure it here, then place the blocks: the rows of a
/// block do not depend on its direction. A scratch that was never measured places by the nominal
/// box.
pub fn block_sizes(
    list: &DisplayList,
    spans: &BlockSpans,
    set: &TargetSet,
    scratch: &mut DeclutterScratch,
) {
    let out = &mut scratch.sizes;
    out.clear();
    for index in 0..spans.rows.len() {
        let (Some((first, rows)), Some(&address)) = (block_span(spans, index), set.addr.get(index))
        else {
            continue;
        };
        let mut hull = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut measured = false;
        for ink in (first..first + rows).filter_map(|row| row_ink(list, row)) {
            measured = true;
            hull = [
                hull[0].min(ink[0]),
                hull[1].min(ink[1]),
                hull[2].max(ink[2]),
                hull[3].max(ink[3]),
            ];
        }
        if measured {
            out.push(BlockSize {
                address,
                w: hull[2] - hull[0],
                h: hull[3] - hull[1],
            });
        }
    }
    out.sort_unstable_by_key(|b| b.address);
    out.dedup_by_key(|b| b.address);
}

/// How many pairs of data blocks have text rows whose boxes intersect. A row's box is the
/// bounds of its text ([`font::text_block_bounds_px`]) less its own 2 px margin, so two rows that
/// only touch do not count. This is the frame check for blocks: a pair counts once, however many
/// of its rows meet. A7.1: the scratch is one box per block row, allocated per call (a
/// measurement, not a frame path).
pub fn block_row_overlaps(list: &DisplayList, spans: &BlockSpans) -> u32 {
    let mut blocks: Vec<(Vec<[i32; 4]>, [i32; 4])> = Vec::new();
    for index in 0..spans.rows.len() {
        let Some((first, rows)) = block_span(spans, index) else {
            continue;
        };
        let mut boxes = Vec::with_capacity(rows);
        let mut hull = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for ink in (first..first + rows).filter_map(|row| row_ink(list, row)) {
            hull = [
                hull[0].min(ink[0]),
                hull[1].min(ink[1]),
                hull[2].max(ink[2]),
                hull[3].max(ink[3]),
            ];
            boxes.push(ink);
        }
        if !boxes.is_empty() {
            blocks.push((boxes, hull));
        }
    }
    let mut pairs = 0u32;
    for (i, (a, ha)) in blocks.iter().enumerate() {
        for (b, hb) in blocks.iter().skip(i + 1) {
            if boxes_overlap(ha, hb) && a.iter().any(|ra| b.iter().any(|rb| boxes_overlap(ra, rb)))
            {
                pairs = pairs.saturating_add(1);
            }
        }
    }
    pairs
}

/// The line row of the leader line the traffic build drew from target `index`'s symbol to its
/// block; `None` when it drew none (a block beside its symbol, or no block).
pub fn block_leader(spans: &BlockSpans, index: usize) -> Option<usize> {
    spans
        .leader
        .get(index)
        .filter(|&&row| row != NO_LEADER)
        .map(|&row| row as usize)
}

/// Number of targets in the set.
pub fn targets_len(s: &TargetSet) -> usize {
    s.lat_e7.len()
}

/// The capacity the set was made with.
pub fn targets_capacity(s: &TargetSet) -> usize {
    s.capacity
}

/// Targets refused because the set was full, since the last [`targets_clear`].
pub fn targets_refused(s: &TargetSet) -> u32 {
    s.refused_full
}

/// Targets refused because they were not valid, since the last [`targets_clear`].
pub fn targets_malformed(s: &TargetSet) -> u32 {
    s.refused_malformed
}

/// The columns of the set, for reading.
pub fn targets_columns(s: &TargetSet) -> TargetColumns<'_> {
    TargetColumns {
        lat_e7: &s.lat_e7,
        lon_e7: &s.lon_e7,
        track_ddeg: &s.track_ddeg,
        gs_dkt: &s.gs_dkt,
        alt_ft: &s.alt_ft,
        addr: &s.addr,
        ident: &s.ident,
        ident_age_s: &s.ident_age_s,
        ident_state: &s.ident_state,
        callsign: &s.callsign,
        flags: &s.flags,
        vrate_fpm: &s.vrate_fpm,
        reacq_age_s: &s.reacq_age_s,
        meas_age_s: &s.meas_age_s,
        r95_m: &s.r95_m,
        trail_len: &s.trail_len,
        trail_lat_e7: &s.trail_lat_e7,
        trail_lon_e7: &s.trail_lon_e7,
        screen_x16: &s.screen.x16,
        screen_y16: &s.screen.y16,
    }
}

/// Empties the set and its refusal counts for the next frame, keeping every capacity.
pub fn targets_clear(s: &mut TargetSet) {
    s.refused_full = 0;
    s.refused_malformed = 0;
    s.lat_e7.clear();
    s.lon_e7.clear();
    s.track_ddeg.clear();
    s.gs_dkt.clear();
    s.alt_ft.clear();
    s.addr.clear();
    s.ident.clear();
    s.ident_age_s.clear();
    s.ident_state.clear();
    s.callsign.clear();
    s.flags.clear();
    s.vrate_fpm.clear();
    s.reacq_age_s.clear();
    s.meas_age_s.clear();
    s.r95_m.clear();
    s.trail_len.clear();
    s.trail_lat_e7.clear();
    s.trail_lon_e7.clear();
    s.code_count.fill(0);
    s.screen.x16.clear();
    s.screen.y16.clear();
    s.screen.generation = s.screen.generation.wrapping_add(1);
    s.screen.sealed = None;
}

/// Records that the screen positions pushed with the targets are those of `proj` for the set as
/// it is now: any later push or clear makes them stale.
pub fn targets_seal_screen(s: &mut TargetSet, proj: &Projection) {
    s.screen.sealed = Some((*proj, s.screen.generation));
}

/// The screen positions of the targets, in set order, when they are current: made with `proj`
/// for the set as it is (no push or clear since they were sealed). A target pushed without a
/// position has `i32::MIN` in both columns. `None` when they are not current, which tells the
/// caller to project the targets itself.
pub fn targets_screen<'a>(s: &'a TargetSet, proj: &Projection) -> Option<(&'a [i32], &'a [i32])> {
    let (sealed_for, generation) = s.screen.sealed?;
    (generation == s.screen.generation
        && sealed_for == *proj
        && s.screen.x16.len() == s.lat_e7.len()
        && s.screen.y16.len() == s.lat_e7.len())
    .then_some((&s.screen.x16, &s.screen.y16))
}

/// Where target `i` is on the map: its screen position when `screen` (from [`targets_screen`])
/// holds one, else [`map_position`] of its latitude and longitude.
pub(crate) fn target_map_position(
    screen: Option<(&[i32], &[i32])>,
    proj: &Projection,
    i: usize,
    lat_e7: i32,
    lon_e7: i32,
) -> MapPos {
    if let Some((&x, &y)) = screen.and_then(|(xs, ys)| xs.get(i).zip(ys.get(i))) {
        if x != NO_SCREEN && y != NO_SCREEN {
            return MapPos::On((x, y));
        }
    }
    map_position(proj, lat_e7, lon_e7)
}

/// True when `lat_e7`, `lon_e7` is a position on the globe (within 90 and 180 degrees).
pub fn position_valid(lat_e7: i32, lon_e7: i32) -> bool {
    (-LAT_E7_MAX..=LAT_E7_MAX).contains(&lat_e7) && (-LON_E7_MAX..=LON_E7_MAX).contains(&lon_e7)
}

/// What is wrong with a target, if anything (E5).
fn malformed(t: &Target) -> Option<&'static str> {
    let n = usize::from(t.trail_len);
    if n > MAX_TRAIL {
        return Some("trail length above the maximum");
    }
    if !position_valid(t.lat_e7, t.lon_e7) {
        return Some("position outside the globe");
    }
    if t.trail.iter().take(n).any(|p| !position_valid(p.0, p.1)) {
        return Some("history position outside the globe");
    }
    if t.flags & !FLAGS_KNOWN != 0 {
        return Some("unknown flag bits");
    }
    if t.flags & T_MEASUREMENT_OLD != 0 && t.flags & T_MEASUREMENT_AGE_UNKNOWN != 0 {
        return Some("measurement age both old and unknown");
    }
    if t.flags & T_MEASUREMENT_OLD != 0 && t.meas_age_s < MEAS_OLD_S {
        return Some("old measurement younger than the old boundary");
    }
    if t.meas_age_s > MEAS_AGE_99_PLUS {
        return Some("measurement age above the largest shown");
    }
    if t.ident_state > IDENT_CONFLICT
        || (t.ident_state == IDENT_OBSERVED && (t.ident == NO_IDENT || t.ident > 0o7777))
        || (t.ident_state == IDENT_UNKNOWN && t.ident != NO_IDENT)
        || (t.ident_state == IDENT_CONFLICT
            && t.ident != NO_IDENT
            && emergency_word(t.ident, IDENT_CONFLICT).is_none())
    {
        return Some("invalid observed Mode 3/A state");
    }
    None
}

/// Adds a target, or refuses it and counts it: at capacity the call returns
/// [`TrafficError::Full`], a target that is not valid [`TrafficError::Malformed`].
pub fn targets_push(s: &mut TargetSet, t: &Target) -> Result<(), TrafficError> {
    push_target(s, t, None)
}

/// [`targets_push`] with the target's screen position (1/16 pixel) as the projection of the set
/// gives it, which [`targets_screen`] hands to the later steps of the frame once
/// [`targets_seal_screen`] has been called.
pub fn targets_push_at(
    s: &mut TargetSet,
    t: &Target,
    screen: (i32, i32),
) -> Result<(), TrafficError> {
    push_target(s, t, Some(screen))
}

fn push_target(
    s: &mut TargetSet,
    t: &Target,
    screen: Option<(i32, i32)>,
) -> Result<(), TrafficError> {
    if s.lat_e7.len() >= s.capacity {
        s.refused_full = s.refused_full.saturating_add(1);
        return Err(TrafficError::Full {
            capacity: s.capacity,
        });
    }
    if let Some(what) = malformed(t) {
        s.refused_malformed = s.refused_malformed.saturating_add(1);
        return Err(TrafficError::Malformed { what });
    }
    s.lat_e7.push(t.lat_e7);
    s.lon_e7.push(t.lon_e7);
    s.track_ddeg.push(t.track_ddeg);
    s.gs_dkt.push(t.gs_dkt);
    s.alt_ft.push(t.alt_ft);
    s.addr.push(t.addr);
    s.ident.push(t.ident);
    s.ident_age_s.push(t.ident_age_s);
    s.ident_state.push(t.ident_state);
    if counts_toward_duplicate(t.ident, t.ident_state, t.ident_age_s) {
        if let Some(n) = s.code_count.get_mut(usize::from(t.ident)) {
            *n = n.saturating_add(1);
        }
    }
    s.callsign.push(t.callsign);
    s.flags.push(t.flags);
    s.vrate_fpm.push(t.vrate_fpm);
    s.reacq_age_s.push(t.reacq_age_s);
    s.meas_age_s.push(t.meas_age_s);
    s.r95_m.push(t.r95_m);
    // Checked above: at most MAX_TRAIL (16).
    let n = usize::from(t.trail_len);
    s.trail_len.push(t.trail_len);
    let (x16, y16) = screen.unwrap_or((NO_SCREEN, NO_SCREEN));
    s.screen.x16.push(x16);
    s.screen.y16.push(y16);
    s.screen.generation = s.screen.generation.wrapping_add(1);
    for k in 0..MAX_TRAIL {
        let (la, lo) = if k < n {
            t.trail.get(k).copied().unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        s.trail_lat_e7.push(la);
        s.trail_lon_e7.push(lo);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod checkpoint_tests {
    use super::*;

    // REQ: OA-DSP-060
    #[test]
    fn a_stored_screen_point_is_used_only_when_both_its_coordinates_are_set() {
        let proj =
            crate::core::project::projection_new(419_786_000, -879_048_000, 20.0, 800, 600, 0)
                .unwrap();
        let (lat, lon) = (419_786_000, -879_048_000);
        let fresh = map_position(&proj, lat, lon);
        assert!(matches!(fresh, MapPos::On(_)), "the centre is on the map");
        let used = target_map_position(Some((&[5], &[7])), &proj, 0, lat, lon);
        assert_eq!(
            used,
            MapPos::On((5, 7)),
            "a set point is read, not recomputed"
        );
        for (xs, ys) in [
            ([5], [NO_SCREEN]),
            ([NO_SCREEN], [7]),
            ([NO_SCREEN], [NO_SCREEN]),
        ] {
            let got = target_map_position(Some((&xs, &ys)), &proj, 0, lat, lon);
            assert_eq!(
                got, fresh,
                "an unset coordinate means the position is recomputed"
            );
        }
        assert_eq!(target_map_position(None, &proj, 0, lat, lon), fresh);
        assert_eq!(
            target_map_position(Some((&[5], &[7])), &proj, 1, lat, lon),
            fresh
        );
    }

    // The traffic build records the line row of each block's leader line, so a layout pass moves
    // that line with the block and no other. REQ: OA-REG-085
    #[test]
    fn the_build_records_the_leader_line_row_of_each_block() {
        let mut set = targets_new(2).unwrap();
        for (lat, addr) in [(419_786_000, 1), (419_800_000, 2)] {
            let t = Target {
                lat_e7: lat,
                lon_e7: -879_048_000,
                alt_ft: 20_000,
                addr,
                ident_age_s: u32::MAX,
                r95_m: f32::NAN,
                trail: [(0, 0); MAX_TRAIL],
                callsign: *b"UAL001\0\0",
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: NO_IDENT,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_UNKNOWN,
            };
            targets_push(&mut set, &t).unwrap();
        }
        let mut list =
            crate::core::list::list_new(traffic_caps(2, &DEFAULT_STYLE).unwrap()).unwrap();
        let proj =
            crate::core::project::projection_new(419_786_000, -879_048_000, 20.0, 800, 600, 0)
                .unwrap();
        let mut spans = block_spans_new(2);
        build_traffic_spans(
            &mut list,
            &proj,
            &oa_geo::wgs84(),
            &set,
            &DEFAULT_STYLE,
            None,
            &mut spans,
        )
        .unwrap();
        for index in 0..2 {
            let row = block_leader(&spans, index).expect("a leader line");
            assert_eq!(list.lines.layer.get(row), Some(&LAYER_LEADER));
        }
        assert_ne!(block_leader(&spans, 0), block_leader(&spans, 1));
        assert_eq!(block_leader(&spans, 2), None);
        assert_eq!(block_leader(&block_spans_from_rows(&[(0, 1)]), 0), None);
    }

    // A row of alert tags is made of the display's own tags only, the conflict alert's of every
    // grade among them, single-spaced, and is not empty: a callsign, a doubt tag or a word with
    // anything added is not one.
    // REQ: OA-REG-085, OA-DSP-174
    #[test]
    fn a_row_of_alert_tags_is_only_the_displays_own_tags_single_spaced() {
        for line in [
            "CA",
            "LA",
            "ALT",
            "RTE",
            "SUA",
            "CA LA",
            "CA LA ALT RTE",
            "RTE CA",
            "CA!! LA",
        ] {
            assert!(is_alert_tag_line(line), "{line}");
        }
        for tag in CA_TAGS {
            assert!(is_alert_tag_line(tag), "{tag}");
        }
        assert!(!is_alert_tag_line("CA!!!") && !is_alert_tag_line("CA !"));
        for line in [
            "", "C", "CAA", "ACA", "CA  LA", " CA", "CA ", "ca", "UAL1", "CA UAL1", "UAL1 CA",
            "LQ", "OLD 30", "CA LQ", "ALTS", "RT",
        ] {
            assert!(!is_alert_tag_line(line), "{line:?}");
        }
    }

    // Two spans are the same blocks when they hold the same rows, wherever their leader lines are.
    // REQ: OA-REG-085
    #[test]
    fn spans_are_equal_when_their_blocks_are() {
        let plain = block_spans_from_rows(&[(0, 2), (2, 3)]);
        let mut led = plain.clone();
        *led.leader.get_mut(1).unwrap() = 9;
        assert_eq!(plain, led);
        assert_ne!(plain, block_spans_from_rows(&[(0, 2), (2, 4)]));
        assert_ne!(plain, block_spans_from_rows(&[(0, 2), (3, 3)]));
        assert_ne!(plain, block_spans_from_rows(&[(1, 2), (2, 3)]));
        assert_ne!(plain, block_spans_from_rows(&[(0, 2)]));
    }

    #[test]
    fn block_spans_reserve_their_capacity_and_a_build_never_grows_it() {
        let spans = block_spans_new(7);
        assert!(spans.first.capacity() >= 7 && spans.rows.capacity() >= 7);
        assert!(spans.leader.capacity() >= 7);
        assert!(spans.first.is_empty() && spans.rows.is_empty());
        let set = targets_new(7).unwrap();
        let mut list =
            crate::core::list::list_new(traffic_caps(7, &DEFAULT_STYLE).unwrap()).unwrap();
        let proj =
            crate::core::project::projection_new(419_786_000, -879_048_000, 20.0, 800, 600, 0)
                .unwrap();
        let mut spans = spans;
        let (first, rows, leader) = (
            spans.first.capacity(),
            spans.rows.capacity(),
            spans.leader.capacity(),
        );
        build_traffic_spans(
            &mut list,
            &proj,
            &oa_geo::wgs84(),
            &set,
            &DEFAULT_STYLE,
            None,
            &mut spans,
        )
        .unwrap();
        assert_eq!(
            (
                spans.first.capacity(),
                spans.rows.capacity(),
                spans.leader.capacity()
            ),
            (first, rows, leader)
        );
    }

    #[test]
    fn target_checkpoint_retains_target_and_trail_reservations() {
        let source = targets_new(3).unwrap();
        let checkpoint = targets_checkpoint(&source).expect("empty target set checkpoints");

        assert_eq!(checkpoint.capacity, source.capacity);
        assert!(checkpoint.lat_e7.capacity() >= source.capacity);
        let trail_capacity = source.capacity * MAX_TRAIL;
        assert!(checkpoint.trail_lat_e7.capacity() >= trail_capacity);
        assert!(checkpoint.trail_lon_e7.capacity() >= trail_capacity);
    }
}

/// How traffic is drawn. Plain data; A7.2: cold struct (one per display).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrafficStyle {
    /// Velocity vector, minutes of flight: its own control, 0 (off) and by convention 1, 2, 4 or 8;
    /// any value to [`MAX_VECTOR_MIN`] is drawn.
    pub vector_min: f64,
    /// History positions drawn, at most [`MAX_TRAIL`].
    pub trail_n: u8,
    /// A reacquired mark is drawn for this many seconds.
    pub reacquired_s: u16,
    /// Where a block hangs from its symbol, unless the block has its own ([`BlockLeader`]).
    pub leader_dir: LeaderDir,
    /// The leader length, 0 to [`MAX_LEADER_LEN`], unless the block has its own.
    pub leader_len: u8,
    /// Text size of a data block, pixels (1 to [`MAX_BLOCK_PX`]); [`BLOCK_SIZE`] by default. A
    /// position profile raises it ([`crate::core::profile::block_style`]).
    pub block_px: u8,
    /// A block with no ownership entry carries [`UNKNOWN_OWNER_MARK`], so that it differs from an
    /// owned block by more than colour (FAA-HF-STD-010A 5.2). On by default; the regional session
    /// turns it off where no position is configured.
    pub unknown_mark: bool,
}

/// Where a data block sits from its symbol: eight directions, and centred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderDir {
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    NW,
    /// Centred above the symbol, with no leader line; the length is ignored.
    Centred,
}

impl LeaderDir {
    /// The eight directions in the order the declutter tries them: the right side first, so the
    /// block reads left to right.
    pub const PREFERENCE: [LeaderDir; 8] = [
        LeaderDir::E,
        LeaderDir::NE,
        LeaderDir::SE,
        LeaderDir::N,
        LeaderDir::S,
        LeaderDir::W,
        LeaderDir::NW,
        LeaderDir::SW,
    ];

    /// The name the command line spells it with.
    pub const fn name(self) -> &'static str {
        match self {
            LeaderDir::N => "N",
            LeaderDir::NE => "NE",
            LeaderDir::E => "E",
            LeaderDir::SE => "SE",
            LeaderDir::S => "S",
            LeaderDir::SW => "SW",
            LeaderDir::W => "W",
            LeaderDir::NW => "NW",
            LeaderDir::Centred => "C",
        }
    }

    /// The direction called `name` (see [`LeaderDir::name`]), or `None`.
    pub fn parse(name: &str) -> Option<LeaderDir> {
        [
            LeaderDir::N,
            LeaderDir::NE,
            LeaderDir::E,
            LeaderDir::SE,
            LeaderDir::S,
            LeaderDir::SW,
            LeaderDir::W,
            LeaderDir::NW,
            LeaderDir::Centred,
        ]
        .into_iter()
        .find(|d| d.name() == name)
    }

    /// Unit step of the direction, x to the right and y down.
    const fn unit(self) -> (i32, i32) {
        match self {
            LeaderDir::N | LeaderDir::Centred => (0, -1),
            LeaderDir::NE => (1, -1),
            LeaderDir::E => (1, 0),
            LeaderDir::SE => (1, 1),
            LeaderDir::S => (0, 1),
            LeaderDir::SW => (-1, 1),
            LeaderDir::W => (-1, 0),
            LeaderDir::NW => (-1, -1),
        }
    }
}

/// Longest leader, in steps.
pub const MAX_LEADER_LEN: u8 = 3;

/// The leader of one block, which takes the place of the style's for that aircraft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockLeader {
    pub address: u32,
    pub dir: LeaderDir,
    pub len: u8,
}

/// Where a block goes: the attach point at the end of the leader, the top-left of the first row
/// (the row's anchor, for the alignment), the text alignment and the leader line, if any. All in
/// 1/16 pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BlockPlace {
    end: (i32, i32),
    anchor: (i32, i32),
    align: u8,
    line: Option<((i32, i32), (i32, i32))>,
}

/// `n` pixels along one axis of `unit`, with the diagonals scaled by 181/256 (1/sqrt 2).
fn along(unit: (i32, i32), n: i32) -> (i32, i32) {
    let scale = |u: i32| match u {
        _ if unit.0 != 0 && unit.1 != 0 => u * (n * 181 / 256),
        _ => u * n,
    };
    (scale(unit.0), scale(unit.1))
}

/// The place of a block of leader `dir` and `len` about the symbol at `center`.
fn block_place(center: (i32, i32), dir: LeaderDir, len: u8, bpx: u8) -> BlockPlace {
    let len = if dir == LeaderDir::Centred {
        0
    } else {
        i32::from(len.min(MAX_LEADER_LEN))
    };
    let unit = dir.unit();
    let off = along(unit, LEADER_BASE_PX + LEADER_STEP_PX * len);
    let end = add(center, px(off.0), px(off.1));
    let top = match unit.1 {
        -1 => -nominal(BLOCK_NOMINAL_H, bpx),
        0 => -nominal(BLOCK_NOMINAL_H, bpx) / 2,
        _ => 0,
    };
    let align = match unit.0 {
        1 => ALIGN_LEFT,
        -1 => ALIGN_RIGHT,
        _ => ALIGN_CENTRE,
    };
    let line = (len > 0).then(|| {
        let from = along(unit, LEADER_START_PX);
        (add(center, px(from.0), px(from.1)), end)
    });
    BlockPlace {
        end,
        anchor: add(end, 0, px(top)),
        align,
        line,
    }
}

/// The box a block of `dir` and `len` is allowed, `[x0, y0, x1, y1]` in pixels about the symbol.
pub fn block_box(dir: LeaderDir, len: u8) -> [i32; 4] {
    block_box_px(dir, len, BLOCK_SIZE)
}

/// [`block_box`] for blocks of text size `bpx`: the box grows in proportion to the text.
pub fn block_box_px(dir: LeaderDir, len: u8, bpx: u8) -> [i32; 4] {
    let place = block_place((0, 0), dir, len, bpx);
    let (x, y) = (place.anchor.0 / 16, place.anchor.1 / 16);
    let (w, h) = (nominal(BLOCK_NOMINAL_W, bpx), nominal(BLOCK_NOMINAL_H, bpx));
    let (x0, x1) = match place.align {
        ALIGN_LEFT => (x, x + w),
        ALIGN_RIGHT => (x - w, x),
        _ => (x - w / 2, x + w / 2),
    };
    [x0, y, x1, y + h]
}

/// [`block_box_px`] for a block measured `w` wide and `h` high: the nominal box fixes where the
/// block hangs, and the measured one fills it from its anchor, to the right of a left-aligned
/// block, to the left of a right-aligned one and about the middle of a centred one.
pub fn block_box_measured(dir: LeaderDir, len: u8, bpx: u8, w: i32, h: i32) -> [i32; 4] {
    let b = block_box_px(dir, len, bpx);
    let (x0, x1) = match block_place((0, 0), dir, len, bpx).align {
        ALIGN_LEFT => (b[0], b[0] + w),
        ALIGN_RIGHT => (b[2] - w, b[2]),
        _ => ((b[0] + b[2] - w) / 2, (b[0] + b[2] + w) / 2),
    };
    [x0, b[1], x1, b[1] + h]
}

/// The measured extent `scratch` holds for the block of `address`, if it was measured.
pub fn measured_size(scratch: &DeclutterScratch, address: u32) -> Option<BlockSize> {
    scratch
        .sizes
        .binary_search_by_key(&address, |s| s.address)
        .ok()
        .and_then(|i| scratch.sizes.get(i))
        .copied()
}

/// Most targets the declutter places; the rest keep the style's leader. It compares every pair,
/// so the work is bounded.
pub const MAX_DECLUTTER_TARGETS: usize = 2048;

/// Tables for [`declutter_leaders`], made once.
// A7.2: cold struct (one per display).
#[derive(Clone, Debug)]
pub struct DeclutterScratch {
    /// Symbol centres of the targets on the map, in pixels, and their addresses.
    centres: Vec<(i32, i32, u32)>,
    /// The boxes of the blocks placed so far, in pixels.
    placed: Vec<[i32; 4]>,
    /// The measured extent of blocks ([`block_sizes`]); a block without one is placed by the
    /// nominal box.
    sizes: Vec<BlockSize>,
}

/// Scratch for up to `capacity` targets (at most [`MAX_DECLUTTER_TARGETS`] are used).
pub fn declutter_scratch_new(capacity: usize) -> DeclutterScratch {
    let n = capacity.min(MAX_DECLUTTER_TARGETS);
    DeclutterScratch {
        centres: Vec::with_capacity(n),
        placed: Vec::with_capacity(n),
        sizes: Vec::new(),
    }
}

/// True when two boxes `[x0, y0, x1, y1]` share area; boxes that only touch do not.
pub fn boxes_overlap(a: &[i32; 4], b: &[i32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Picks a leader direction for the block of every target on the map so that blocks do not cover
/// each other or another target's symbol, and writes the choices, strictly address-sorted, to
/// `out` for [`BlockMarks::leaders`].
///
/// * `fixed` are the blocks whose leader the controller set: they keep it, and are placed first.
/// * `prev` is the choice of the frame before (the `out` of the last call). A block keeps its
///   direction while it is still clear, so a block does not hop between frames; the controller
///   sees it move only when something would cover it. With an empty `prev` the choice is a pure
///   function of this frame.
/// * Otherwise the first clear direction in [`LeaderDir::PREFERENCE`] is taken, at the style's
///   length; if none is clear, the one that covers least.
///
/// Targets are placed in set order. Only the first [`MAX_DECLUTTER_TARGETS`] on the map are
/// placed; the others are not in `out` and keep the style's leader. `out` and `scratch` are
/// cleared and reused: with their capacity reserved this allocates nothing.
pub fn declutter_leaders(
    proj: &Projection,
    set: &TargetSet,
    style: &TrafficStyle,
    fixed: &[BlockLeader],
    prev: &[BlockLeader],
    scratch: &mut DeclutterScratch,
    out: &mut Vec<BlockLeader>,
) {
    scratch.centres.clear();
    for i in 0..set.lat_e7.len() {
        if scratch.centres.len() >= MAX_DECLUTTER_TARGETS {
            break;
        }
        let (Some(&lat), Some(&lon), Some(&addr)) =
            (set.lat_e7.get(i), set.lon_e7.get(i), set.addr.get(i))
        else {
            continue;
        };
        if let MapPos::On((x, y)) = map_position(proj, lat, lon) {
            scratch.centres.push((x / 16, y / 16, addr));
        }
    }
    declutter_placed(style, fixed, prev, scratch, out);
}

/// [`declutter_leaders`] over the symbol centres already in `scratch` (pixels, with the
/// addresses), in the order they are placed.
fn declutter_placed(
    style: &TrafficStyle,
    fixed: &[BlockLeader],
    prev: &[BlockLeader],
    scratch: &mut DeclutterScratch,
    out: &mut Vec<BlockLeader>,
) {
    out.clear();
    scratch.placed.clear();
    // Taken out so the closures below can read it while `scratch` is written.
    let sizes = std::mem::take(&mut scratch.sizes);
    let at = |list: &[BlockLeader], addr: u32| {
        list.binary_search_by_key(&addr, |l| l.address)
            .ok()
            .and_then(|i| list.get(i))
            .copied()
    };
    let box_of = |addr: u32, dir: LeaderDir, len: u8| match sizes
        .binary_search_by_key(&addr, |s| s.address)
        .ok()
        .and_then(|i| sizes.get(i))
    {
        Some(size) => block_box_measured(dir, len, style.block_px, size.w, size.h),
        None => block_box_px(dir, len, style.block_px),
    };
    let place = |scratch: &mut DeclutterScratch,
                 (cx, cy): (i32, i32),
                 addr: u32,
                 dir: LeaderDir,
                 len: u8| {
        let b = box_of(addr, dir, len);
        scratch
            .placed
            .push([b[0] + cx, b[1] + cy, b[2] + cx, b[3] + cy]);
    };
    // First the blocks the controller fixed.
    for k in 0..scratch.centres.len() {
        let Some(&(cx, cy, addr)) = scratch.centres.get(k) else {
            continue;
        };
        if let Some(l) = at(fixed, addr) {
            place(scratch, (cx, cy), addr, l.dir, l.len);
            out.push(l);
        }
    }
    for k in 0..scratch.centres.len() {
        let Some(&(cx, cy, addr)) = scratch.centres.get(k) else {
            continue;
        };
        if at(fixed, addr).is_some() {
            continue;
        }
        let len = style.leader_len;
        let covered = |scratch: &DeclutterScratch, dir: LeaderDir| {
            let b = box_of(addr, dir, len);
            let b = [b[0] + cx, b[1] + cy, b[2] + cx, b[3] + cy];
            let blocks = scratch
                .placed
                .iter()
                .filter(|p| boxes_overlap(&b, p))
                .count();
            let symbols = scratch
                .centres
                .iter()
                .filter(|&&(sx, sy, a)| {
                    a != addr
                        && boxes_overlap(
                            &b,
                            &[
                                sx - SYMBOL_CLEAR_PX,
                                sy - SYMBOL_CLEAR_PX,
                                sx + SYMBOL_CLEAR_PX,
                                sy + SYMBOL_CLEAR_PX,
                            ],
                        )
                })
                .count();
            blocks + symbols
        };
        let kept = at(prev, addr).map(|l| l.dir);
        let mut best: Option<(usize, LeaderDir)> = None;
        for dir in kept.into_iter().chain(LeaderDir::PREFERENCE) {
            let n = covered(scratch, dir);
            if best.is_none_or(|(least, _)| n < least) {
                best = Some((n, dir));
            }
            if n == 0 {
                break;
            }
        }
        let dir = best.map_or(style.leader_dir, |(_, d)| d);
        place(scratch, (cx, cy), addr, dir, len);
        out.push(BlockLeader {
            address: addr,
            dir,
            len,
        });
    }
    scratch.sizes = sizes;
    out.sort_unstable_by_key(|l| l.address);
    out.dedup_by_key(|l| l.address);
}

/// [`declutter_leaders`] for targets whose symbol centres are given in whole pixels, with their
/// addresses, in the order they are placed (the targets that are on the map).
pub fn declutter_centres(
    centres: &[(i32, i32, u32)],
    style: &TrafficStyle,
    fixed: &[BlockLeader],
    prev: &[BlockLeader],
    scratch: &mut DeclutterScratch,
    out: &mut Vec<BlockLeader>,
) {
    scratch.centres.clear();
    scratch
        .centres
        .extend(centres.iter().take(MAX_DECLUTTER_TARGETS).copied());
    declutter_placed(style, fixed, prev, scratch, out);
}

/// Text retained in a regional traffic block after its current flight-view correlation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrafficBlockDetail {
    /// A same-frame, unambiguous current ZAU FlightView is available.
    Full,
    /// The altitude is known, but no unambiguous current FlightView is available.
    AltitudeOnly,
    /// Neither a permitted full FlightView nor a usable altitude is available.
    SymbolOnly,
}

/// What the caller knows of an address's ground state at the frame's time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrafficGround {
    /// The caller carries no ground state: the target's own [`T_ON_GROUND`] and
    /// [`T_GROUND_UNKNOWN`] bits stand.
    NotReported,
    /// Known airborne: no ground tag.
    Airborne,
    /// Reported on the ground (a current report): tag `GND`.
    OnGround,
    /// Not known to be on the ground or airborne: tag `GND?`.
    Unknown,
}

/// Bounded per-address presentation policy. Entries are strictly increasing by `address`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrafficBlockPolicy {
    pub address: u32,
    pub detail: TrafficBlockDetail,
    /// Exact current FlightView callsign for Full mode; None for fallback modes.
    pub flight_callsign: Option<[u8; 8]>,
    /// The ground state the block shows; see [`TrafficGround`].
    pub ground: TrafficGround,
    /// A flight plan claims this aircraft but is not shown: tag `FP?` at every detail level.
    pub flight_plan_in_doubt: bool,
    /// The identity claims against this aircraft ([`CLAIM_ADDRESS`], [`CLAIM_CALLSIGN`]) and the
    /// position doubt ([`MARK_POSITION_DOUBT`]): tags `ADR?`, `CS2?` and `POS?` at every detail
    /// level, after the tags of the flags.
    pub identity_claims: u8,
    /// The flight's assigned altitude, feet, when it has one single level: the reference of the
    /// altitude conformance check, never drawn by the block itself.
    pub assigned_ft: Option<i32>,
    /// The flight's interim altitude, feet, when it has one single level.
    pub interim_ft: Option<i32>,
    /// The unit that owns the flight, from the corroborated flight view; `None` when the aircraft
    /// has no such view or the view names no owner. The session folds it against its scope unit.
    pub owner_unit: Option<[u8; 8]>,
}

/// [`TrafficBlockPolicy::identity_claims`]: the address was reported from two places no aircraft
/// could have flown between, out and back (OA-TRK-448); tag `ADR?`. The tags of the identity claims
/// are carried by the block policy and not by [`Target::flags`], whose sixteen bits are all in use.
pub const CLAIM_ADDRESS: u8 = 1;
/// Two live addresses carry one usable callsign and are not a formation (OA-TRK-448); tag `CS2?`.
pub const CLAIM_CALLSIGN: u8 = 2;

/// A callsign changed and changed back within 60 s (OA-TRK-448): the block shows the address and
/// the tag `CS?` of the callsign conflict ([`T_CS_CONFLICT`]), which [`policy_flags`] raises.
pub const CLAIM_CS_CHANGED: u8 = 4;

/// The aircraft's reported position is in doubt: radar plots assigned to it keep falling outside
/// where its ADS-B reports put it (the session's check, OA-REG-105 and OA-REG-106); tag `POS?`.
/// Carried in the same byte as the identity claims, and for the same reason: the sixteen bits of
/// [`Target::flags`] are all in use. The engine decides it and the display draws it; it changes no
/// position and no association, and is not an alert.
pub const MARK_POSITION_DOUBT: u8 = 8;

/// The controller suspended the aircraft's data block (JO 7110.65 5-14-8): the symbol, the velocity
/// vector, the alert tags and the doubt tags are drawn, and the rest of the block is not. Carried
/// with the claims for the same reason as [`MARK_POSITION_DOUBT`]. A presentation choice: the
/// engine reads nothing from it, and the policy's detail stays what the correlation made it.
pub const MARK_BLOCK_SUSPENDED: u8 = 16;

/// A separation minimum below 5 NM can apply where the aircraft is and it is not eligible for
/// one, so 5 NM applies to it (OA-CA-070, OA-DSP-181). Carried with the claims for the same reason
/// as [`MARK_POSITION_DOUBT`]: the sixteen bits of [`Target::flags`] are all in use. The engine
/// decides it and the display draws `ISR` for it once the blocks are placed; it changes no
/// position, no association and no layout, and it is not an alert (drawn in the block's ink,
/// never red).
pub const MARK_ISR: u8 = 32;

/// The word written for [`MARK_ISR`].
pub const ISR_TAG: &str = "ISR";

/// Both ground bits (128 and 256); a test checks it against the two flags.
const GROUND_FLAGS: u16 = 0b1_1000_0000;

/// The flags a block shows: the target's own, with its ground bits replaced by the caller's
/// ground state unless that is [`TrafficGround::NotReported`].
pub fn effective_flags(flags: u16, ground: TrafficGround) -> u16 {
    match ground {
        TrafficGround::NotReported => flags,
        TrafficGround::Airborne => flags & !GROUND_FLAGS,
        TrafficGround::OnGround => (flags | T_ON_GROUND) & !T_GROUND_UNKNOWN,
        TrafficGround::Unknown => (flags | T_GROUND_UNKNOWN) & !T_ON_GROUND,
    }
}

/// The flags a block shows: [`effective_flags`], and [`T_FLIGHT_PLAN_DOUBT`] when the policy says
/// a flight plan is in doubt.
pub fn policy_flags(flags: u16, policy: &TrafficBlockPolicy) -> u16 {
    let mut flags = effective_flags(flags, policy.ground);
    if policy.flight_plan_in_doubt {
        flags |= T_FLIGHT_PLAN_DOUBT;
    }
    if policy.identity_claims & CLAIM_CS_CHANGED != 0 {
        flags |= T_CS_CONFLICT;
    }
    flags
}

/// True when the short tag line of an altitude-only or symbol-only block has anything to say.
pub fn doubt_tags_present(flags: u16) -> bool {
    flags & DOUBT_FLAGS != 0
}

/// Clears `flag` on every target of the set; returns how many carried it. For a caller that fills
/// the set from a source whose flags it does not want drawn (the raw fallback draws bare
/// positions).
pub fn targets_unmark(set: &mut TargetSet, flag: u16) -> usize {
    let mut cleared = 0;
    for flags in set.flags.iter_mut() {
        if *flags & flag != 0 {
            *flags &= !flag;
            cleared += 1;
        }
    }
    cleared
}

/// Sets `flag` on every target whose address is in `addrs` (sorted not required); returns how many
/// targets it marked. Only the marks the shell owns (such as [`T_CA_INHIBITED`]) are set this way.
pub fn targets_mark(set: &mut TargetSet, addrs: &[u32], flag: u16) -> usize {
    let mut marked = 0;
    for (addr, flags) in set.addr.iter().zip(set.flags.iter_mut()) {
        if addrs.contains(addr) {
            *flags |= flag;
            marked += 1;
        }
    }
    marked
}

/// No velocity vector, five history dots, a reacquired mark for ten seconds.
pub const DEFAULT_STYLE: TrafficStyle = TrafficStyle {
    vector_min: 0.0,
    trail_n: 5,
    reacquired_s: 10,
    leader_dir: LeaderDir::E,
    leader_len: 1,
    block_px: BLOCK_SIZE,
    unknown_mark: true,
};

impl Default for TrafficStyle {
    fn default() -> Self {
        DEFAULT_STYLE
    }
}

/// Whether a block's alert tag has been acknowledged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertState {
    /// No alert of this kind on the aircraft.
    None,
    /// Raised and not acknowledged: the tag flashes.
    Unacknowledged,
    /// Acknowledged: the tag stays, solid.
    Acknowledged,
}

/// The alert tags on one aircraft's data block: red `CA` for a conflict alert, `LA` for a terrain
/// warning, `ALT` for an altitude deviation, at the top left of the block. The block's own colour does not change (HF-STD-010A 5.2
/// keeps flashing red for unacknowledged alarms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockAlertMark {
    pub address: u32,
    pub conflict: AlertState,
    pub terrain: AlertState,
    /// The altitude deviation (a level bust) tag, beside `CA` and `LA`, never in place of them.
    pub altitude: AlertState,
    /// The route conformance tag (`RTE`), after `ALT`, never in place of any other.
    pub route: AlertState,
    /// The special use airspace tag (`SUA`), after `RTE`, never in place of any other: the aircraft
    /// is predicted to enter a volume (OA-DIF-015).
    pub sua: AlertState,
    /// The grade of the conflict alert on this aircraft, 1 to 3 (`oa_ca::grade::Grade::rank`), or
    /// 0 when it has none: the tag is `CA`, `CA!` or `CA!!` by the grade (OA-CA-074, OA-DSP-174).
    pub conflict_grade: u8,
}

impl BlockAlertMark {
    /// Whether any alert is open, acknowledged or not.
    pub fn any(&self) -> bool {
        [
            self.conflict,
            self.terrain,
            self.altitude,
            self.route,
            self.sua,
        ]
        .iter()
        .any(|&state| state != AlertState::None)
    }
}

/// The conflict alert tag by [`BlockAlertMark::conflict_grade`]: an ungraded alert and the least
/// grade `CA`, then one mark for each grade above. The same words as `oa_ca::grade::Grade::tag`,
/// which the shells' tests hold equal.
pub const CA_TAGS: [&str; 4] = ["CA", "CA", "CA!", "CA!!"];

/// How an unacknowledged tag is drawn in this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flash {
    /// A static frame (a still, a report, a source with no clock): every tag is drawn solid.
    #[default]
    Static,
    /// A live frame in the on half of the flash cycle: every tag is drawn.
    On,
    /// A live frame in the off half: tags that are not acknowledged are left out, so the next
    /// frame shows them again. Acknowledged tags stay.
    Off,
}

/// Half a flash cycle, nanoseconds: 2 Hz on and off, 1 Hz cycle.
pub const FLASH_HALF_PERIOD_NS: i64 = 500_000_000;

/// The flash phase of the frame at `t_ns`: a pure function of the time, so a frame never depends
/// on the one before it. A caller with no acknowledge input passes its frame time and the tags
/// keep flashing; a caller with a still passes [`Flash::Static`].
pub fn flash_at(t_ns: i64) -> Flash {
    if i64::div_euclid(t_ns, FLASH_HALF_PERIOD_NS) % 2 == 0 {
        Flash::On
    } else {
        Flash::Off
    }
}

/// The altitude cleared for one aircraft, from flight data. With it the altitude line takes the
/// ERAM forms of [`altitude_line_text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssignedAltitude {
    pub address: u32,
    /// The assigned altitude, feet.
    pub assigned_ft: i32,
    /// An interim altitude, feet, when one is assigned.
    pub interim_ft: Option<i32>,
}

/// Whether the position owns a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    /// The position owns it: drawn in white with a full data block.
    Owned,
    /// Another position owns it: drawn in green with a limited block (callsign, altitude and the
    /// state tags), which the controller can open to the full block.
    NotOwned,
}

/// The ownership of one track. A track with no entry is of unknown ownership (a replay with no
/// sector assignment): it is drawn in green with a full block and counted as unowned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockOwnership {
    pub address: u32,
    pub owner: Ownership,
}

/// Which kind of surveillance a track has, when only one: the symbol says so without colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackSource {
    /// Only ADS-B reports: a short tick above the symbol.
    AdsbOnly,
    /// Only beacon (secondary radar) replies: a short tick below the symbol.
    BeaconOnly,
}

/// The source of one track. A track with no entry has several sources or an unknown one and keeps
/// the plain symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockSource {
    pub address: u32,
    pub source: TrackSource,
}

/// Length in pixels of the tick of a source form, from the symbol's outline; it keeps the form
/// inside the nine pixels the placer keeps clear around a symbol.
pub const SOURCE_TICK_PX: i32 = 3;

/// A track whose block shows a pending point-out: the tag `PO` joins the state tags of the block
/// (the row after the altitude), solid, in the block's own colour. It is a coordination mark, not
/// an alert, so it is not in the red row of the alert tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockPointOut {
    pub address: u32,
}

/// The tag of a pending point-out. Our own short text: no ERAM reference names one.
pub const POINT_OUT_TAG: &str = "PO";

/// What a frame adds to the data blocks, by aircraft address. Each slice is strictly increasing by
/// address and need not cover every target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockMarks<'a> {
    /// The per-address block detail, as for [`build_traffic_with_policy`].
    pub policy: Option<&'a [TrafficBlockPolicy]>,
    /// Alert tags (`CA`, `LA`).
    pub alerts: &'a [BlockAlertMark],
    /// How an unacknowledged tag is drawn in this frame.
    pub flash: Flash,
    /// Assigned altitudes, for the altitude line.
    pub assigned: &'a [AssignedAltitude],
    /// Who owns each track, for the colour and the limited block.
    pub ownership: &'a [BlockOwnership],
    /// A leader for particular blocks, in place of the style's.
    pub leaders: &'a [BlockLeader],
    /// Tracks with one surveillance source, for the symbol's form.
    pub sources: &'a [BlockSource],
    /// Tracks with a point-out pending between this position and another, for the `PO` tag.
    pub pointouts: &'a [BlockPointOut],
    /// Text size of the notices at the bottom left, pixels; `None` is [`NOTICE_SIZE`].
    pub notice_px: Option<u8>,
    /// How the blocks are laid out: the product's or the ERAM look's ([`Look`]).
    pub look: Look,
    /// The destination each block names on its last line in the ERAM look, by address.
    pub destinations: &'a [BlockDestination],
    /// The emergency the engine states for an aircraft whose observed code does not state it (an
    /// ADS-B status does), by address.
    pub emergencies: &'a [BlockEmergency],
}

/// The emergency the engine states for one aircraft that its observed code does not: the emergency
/// code the word is drawn for (7700, 7600 or 7500, the codes of the same meaning as the ADS-B
/// status), drawn in place of the word of the target's own code. It says nothing of the Mode A line,
/// which shows the code the aircraft squawks; the display adds no claim about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per aircraft with a status that no code of its own repeats.
pub struct BlockEmergency {
    pub address: u32,
    pub code: u16,
}

/// The destination of one aircraft, for the last line of its full block in the ERAM look: up to four ASCII
/// characters, zero padded (an airport identifier such as `KDEN`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per aircraft with a flight plan.
pub struct BlockDestination {
    pub address: u32,
    pub text: [u8; 4],
}

/// What one block is given beyond its target: the extras of [`BlockMarks`] for its address.
#[derive(Clone, Copy)]
struct BlockExtras<'a> {
    alert: Option<&'a BlockAlertMark>,
    flash: Flash,
    assigned: Option<&'a AssignedAltitude>,
    /// `None`: ownership unknown.
    owner: Option<Ownership>,
    source: Option<TrackSource>,
    /// Show [`POINT_OUT_TAG`] among the state tags.
    pointout: bool,
    place: BlockPlace,
    block_px: u8,
    /// Draw [`UNKNOWN_OWNER_MARK`] on this block.
    mark: bool,
    look: Look,
    destination: Option<[u8; 4]>,
    /// [`TrafficBlockPolicy::identity_claims`] of the target.
    claims: u8,
}

impl BlockExtras<'_> {
    /// The colour of the track's symbol, leader and block: white when owned, else green.
    fn ink(&self) -> u8 {
        if self.owner == Some(Ownership::Owned) {
            palette::TEXT
        } else {
            palette::TARGET
        }
    }

    /// Whether the aircraft is in an alert, acknowledged or not.
    fn alerted(&self) -> bool {
        self.alert.is_some_and(BlockAlertMark::any)
    }
}

/// What a traffic build drew and left out, by reason (E6). A7.2: cold struct, size guard waived
/// (one per frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrafficStats {
    pub drawn: u32,
    /// Alert tag rows (`CA`, `LA`, `ALT`) drawn this frame, a tag in its off phase not counted.
    pub alert_tags: u32,
    /// Targets whose block shows the `ALT` altitude-deviation tag this frame.
    pub altitude_deviation_tracks: u32,
    /// Leader lines drawn, joining a symbol to its data block.
    pub leader_lines: u32,
    /// Targets drawn as owned (white, full block), as not owned (green, limited block) and of
    /// unknown ownership (green, full block; counted as unowned in the status area).
    pub owned_tracks: u32,
    pub not_owned_tracks: u32,
    pub ownership_unknown_tracks: u32,
    /// Symbols drawn with the ADS-B-only tick, and with the beacon-only tick.
    pub adsb_only_tracks: u32,
    pub beacon_only_tracks: u32,
    /// Targets whose complete data block was allowed by the caller's current-view policy.
    pub full_blocks: u32,
    /// Targets shown with only their known altitude.
    pub altitude_only_blocks: u32,
    /// Targets with a symbol but no text block because altitude and current FlightView were absent.
    pub symbol_only_targets: u32,
    /// Targets whose position is placed but off the map area or under the legend strip. Not a
    /// loss: a scope's edge.
    pub off_screen: u32,
    /// Targets the set refused at capacity. Shown on the frame.
    pub refused: u32,
    /// Targets the set refused as not valid. Shown on the frame.
    pub malformed: u32,
    /// Targets whose columns could not be read (cannot happen through [`targets_push`]); counted
    /// so that an impossible state is not an invisible one.
    pub inconsistent: u32,
    pub with_vector: u32,
    pub coasting: u32,
    pub uncertain: u32,
    pub reacquired: u32,
    /// Targets shown with the `CS?` tag: two callsigns for one address at one instant.
    pub cs_conflict: u32,
    /// Uncertain targets whose 95% radius is unknown (NaN or not positive): the diamond and the
    /// tag `R95?` are drawn, no circle. Shown on the data block, so not a loss.
    pub r95_unknown: u32,
    /// Velocity vectors not drawn because the track was not in [0, 3600) or the geodesic or the
    /// projection failed.
    pub vector_lost: u32,
    /// 95% circles not drawn although the radius is known (the geodesic or the projection failed).
    pub circle_failed: u32,
    /// 95% circles drawn smaller than true because the radius was clamped to the largest the display
    /// list takes (an absurd radius).
    pub circle_radius_clamped: u32,
    /// History dots not drawn because the position did not project.
    pub trail_dropped: u32,
    /// Altitudes beyond what the data block can show, written `999+` or `-99-`: shown, not lost.
    pub alt_display_clamped: u32,
    /// Ground speeds of 1 000 kt or more, written `999+`: shown, not lost.
    pub gs_display_clamped: u32,
    /// LOSS: targets whose position is not on the globe (cannot happen through [`targets_push`]);
    /// not the scope's edge.
    pub invalid_position: u32,
    /// LOSS: targets with a valid position that does not project (a pole, a failed projection);
    /// not the scope's edge.
    pub unprojectable: u32,
    /// Texts the frame could not hold (a text buffer clip).
    pub text_clipped: u32,
    /// Targets whose observed Mode 3/A code is 7500, 7600 or 7700, counted whether or not the
    /// position is on the map area; each on the map area carries its emergency word.
    pub emergency_tracks: u32,
    /// Tracks that share a discrete observed code with another track of the frame, counted
    /// whether or not the position is on the map area; each on the map area carries `DUP`.
    pub duplicate_code_tracks: u32,
}

/// The sum of the counts in `s` that are work lost, as opposed to a scope's edge (`off_screen`) or
/// something the screen shows (`r95_unknown`, `cs_conflict`): G6.
pub fn traffic_loss(s: &TrafficStats) -> u64 {
    [
        s.refused,
        s.malformed,
        s.inconsistent,
        s.invalid_position,
        s.unprojectable,
        s.vector_lost,
        s.circle_failed,
        s.circle_radius_clamped,
        s.trail_dropped,
        s.text_clipped,
    ]
    .iter()
    .fold(0u64, |a, &n| a.saturating_add(u64::from(n)))
}

fn style_check(st: &TrafficStyle) -> Result<(), DisplayError> {
    if !st.vector_min.is_finite() || !(0.0..=MAX_VECTOR_MIN).contains(&st.vector_min) {
        return Err(DisplayError::BadView("vector minutes outside 0 to 30"));
    }
    if usize::from(st.trail_n) > MAX_TRAIL {
        return Err(DisplayError::BadView("trail length above the maximum"));
    }
    if st.leader_len > MAX_LEADER_LEN {
        return Err(DisplayError::BadView("leader length above the maximum"));
    }
    if st.block_px == 0 || st.block_px > MAX_BLOCK_PX {
        return Err(DisplayError::BadView("block text size outside 1 to 100"));
    }
    Ok(())
}

/// Capacities that cannot overflow for up to `max_targets` targets, to be added to the map's
/// ([`caps_add`]). Checked in 128-bit arithmetic against the display limits.
pub fn traffic_caps(max_targets: usize, st: &TrafficStyle) -> Result<ListCaps, DisplayError> {
    style_check(st)?;
    let n = max_targets as u128;
    let rows = |what: &'static str, per: u128, extra: u128| {
        check_limit(what, n * per + extra, MAX_LIST_ROWS)
    };
    Ok(ListCaps {
        // Vector, leader line, diamond (4), X (2) and the source tick, and the dashes of an unplaced
        // block's mark.
        lines: rows("traffic lines", 9 + UNPLACED_MARK_LINES as u128, 0)?,
        // Centre dot and the trail.
        rects: rows("traffic rects", 1 + MAX_TRAIL as u128, 0)?,
        // The 95% circle and the reacquired mark.
        circles: rows("traffic circles", 2, 0)?,
        polylines: 0,
        poly_vertices: 0,
        texts: rows(
            "traffic texts",
            (MAX_BLOCK_LINES + EMERGENCY_LINES) as u128,
            NOTICES as u128,
        )?,
        text_bytes: check_limit(
            "traffic text bytes",
            n * BYTES_PER_TARGET as u128 + (NOTICES * NOTICE_BYTES) as u128,
            MAX_LIST_TEXT_BYTES,
        )?,
    })
}

/// The sum of two capacity sets, each table checked against its display limit.
pub fn caps_add(a: &ListCaps, b: &ListCaps) -> Result<ListCaps, DisplayError> {
    let rows = |what: &'static str, x: usize, y: usize| {
        check_limit(what, x as u128 + y as u128, MAX_LIST_ROWS)
    };
    Ok(ListCaps {
        lines: rows("lines", a.lines, b.lines)?,
        rects: rows("rects", a.rects, b.rects)?,
        circles: rows("circles", a.circles, b.circles)?,
        polylines: rows("polylines", a.polylines, b.polylines)?,
        poly_vertices: rows("polyline vertices", a.poly_vertices, b.poly_vertices)?,
        texts: rows("texts", a.texts, b.texts)?,
        text_bytes: check_limit(
            "text bytes",
            a.text_bytes as u128 + b.text_bytes as u128,
            MAX_LIST_TEXT_BYTES,
        )?,
    })
}

/// Writes the altitude as the data block shows it into `b`: hundreds of feet, rounded down to
/// the lower hundred (toward lower altitude, so the block never shows an altitude above the
/// measured one: 4 949 and 4 950 ft show `049`, 5 000 ft shows `050`, -1 ft shows `-01`), at least
/// two digits, three for flight levels; `---` when absent. An altitude beyond what three digits
/// (`999`, 99 900 ft) or `-99` (-9 900 ft) can show is written with a marker, `999+` (100 000 ft
/// and over) or `-99-` (under -9 900 ft), and the call returns true so that it is counted: a
/// garbage altitude is never a plausible flight level (E6).
pub fn alt_text(b: &mut TextBuf, alt_ft: i32) -> bool {
    if alt_ft == NO_ALT {
        text_push_str(b, "---");
        return false;
    }
    let h = i64::div_euclid(i64::from(alt_ft), 100);
    if h < 0 {
        text_push_char(b, b'-');
        text_push_dec(b, (-h).min(99) as u64, 2);
        if h < -99 {
            text_push_char(b, b'-');
            return true;
        }
    } else {
        text_push_dec(b, h.min(999) as u64, 3);
        if h > 999 {
            text_push_char(b, b'+');
            return true;
        }
    }
    false
}

/// Writes the vertical trend that follows the altitude into `b`: an up arrow at or above
/// [`TREND_FPM`] feet per minute, a down arrow at or below minus that, nothing in between, and `?`
/// when the rate is [`NO_VRATE`] (unknown is never shown as level).
pub fn trend_text(b: &mut TextBuf, vrate_fpm: i16) {
    if vrate_fpm == NO_VRATE {
        text_push_char(b, b'?');
    } else if vrate_fpm >= TREND_FPM {
        text_push_arrow(b, true);
    } else if vrate_fpm <= -TREND_FPM {
        text_push_arrow(b, false);
    }
}

/// A reported altitude within this many feet of the assigned one is at it (`350C`). GUESS: the
/// secondary sources give no figure; 200 ft is the usual Mode C tolerance for being level.
pub const AT_ASSIGNED_FT: i32 = 200;

/// Writes the altitude line of the block into `b` and returns how many of its altitudes were
/// beyond what three digits show ([`alt_text`]).
///
/// With no assigned altitude it is the reported altitude and the trend, as [`alt_text`] and
/// [`trend_text`] write them. With one, it follows ERAM, hundreds of feet throughout:
///
/// | line      | meaning                                                              |
/// |-----------|----------------------------------------------------------------------|
/// | `350C`    | at the assigned altitude (within [`AT_ASSIGNED_FT`]); the reported one is dropped |
/// | `350↑280` | below it and not leaving it downward: assigned, direction, reported   |
/// | `350↓380` | above it and not leaving it upward                                    |
/// | `230+253` | has passed through it and is going on up: assigned, `+`, reported     |
/// | `230-253` | has passed through it and is going on down                            |
/// | `100T253` | an interim altitude, `T`, the reported altitude                       |
/// | `X`       | no Mode C: there is no reported altitude to compare                   |
///
/// Passed through is a climb or descent of [`TREND_FPM`] or more away from the assigned altitude;
/// an unknown rate is read as approaching, never as having passed.
pub fn altitude_line_text(
    b: &mut TextBuf,
    alt_ft: i32,
    vrate_fpm: i16,
    assigned: Option<&AssignedAltitude>,
) -> u32 {
    let Some(assigned) = assigned else {
        let clamped = alt_text(b, alt_ft);
        trend_text(b, vrate_fpm);
        return u32::from(clamped);
    };
    if alt_ft == NO_ALT {
        text_push_char(b, b'X');
        return 0;
    }
    let mut clamps = 0u32;
    let mut put = |b: &mut TextBuf, ft: i32| clamps += u32::from(alt_text(b, ft));
    if let Some(interim) = assigned.interim_ft {
        put(b, interim);
        text_push_char(b, b'T');
        put(b, alt_ft);
        return clamps;
    }
    let off = i64::from(alt_ft) - i64::from(assigned.assigned_ft);
    put(b, assigned.assigned_ft);
    if off.abs() <= i64::from(AT_ASSIGNED_FT) {
        text_push_char(b, b'C');
        return clamps;
    }
    let known = vrate_fpm != NO_VRATE;
    if off.is_positive() {
        if known && vrate_fpm >= TREND_FPM {
            text_push_char(b, b'+');
        } else {
            text_push_arrow(b, false);
        }
    } else if known && vrate_fpm <= -TREND_FPM {
        text_push_char(b, b'-');
    } else {
        text_push_arrow(b, true);
    }
    put(b, alt_ft);
    clamps
}

/// Writes the ground speed as the data block shows it into `b`: whole knots to the nearest, three
/// digits (`042`, `486`); `---` when absent. A speed of 1 000 kt or more is written `999+`, and
/// the call returns true so that it is counted: a garbage speed is never a plausible one (E6).
pub fn gs_text(b: &mut TextBuf, gs_dkt: u16) -> bool {
    if gs_dkt == NO_U16 {
        text_push_str(b, "---");
        return false;
    }
    let kt = (u64::from(gs_dkt) + 5) / 10;
    text_push_dec(b, kt.min(999), 3);
    if kt > 999 {
        text_push_char(b, b'+');
        return true;
    }
    false
}

/// The characters of a computer ID: digits and letters without 0, 1, I and O, which are read as
/// one another. 32 of them, so three make 32 768 IDs.
const CID_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// The three-character computer ID of the track with aircraft address `addr`. It is a fixed
/// function of the address, so it is the same on every frame, in every run and on every machine
/// for as long as the track exists, and it needs no table. Two addresses can share an ID (32 768
/// IDs, up to 2^24 addresses); the block then still names the aircraft by its callsign.
pub fn cid_of(addr: u32) -> [u8; 3] {
    // A multiplicative hash (the golden-ratio constant), then the top 15 bits.
    let h = addr.wrapping_mul(0x9E37_79B1) >> 17;
    let pick = |shift: u32| {
        CID_ALPHABET
            .get(((h >> shift) & 31) as usize)
            .copied()
            .unwrap_or(b'?')
    };
    [pick(10), pick(5), pick(0)]
}

/// Writes line 3 of a full data block into `b`: the computer ID, a space and the ground speed in
/// whole knots (`K7M 486`). Returns true when the speed was shown as `999+`.
pub fn cid_gs_text(b: &mut TextBuf, addr: u32, gs_dkt: u16) -> bool {
    for c in cid_of(addr) {
        text_push_char(b, c);
    }
    text_push_char(b, b' ');
    gs_text(b, gs_dkt)
}

/// Writes line 1 of the data block into `b`: the callsign without its padding, or the hex address
/// when there is no callsign or `conflict` says two were heard at one instant.
pub fn ident_text(b: &mut TextBuf, callsign: &[u8; 8], addr: u32, conflict: bool) {
    let n = if conflict {
        0
    } else {
        callsign
            .iter()
            .rposition(|&c| c != 0 && c != b' ')
            .map_or(0, |i| i + 1)
    };
    for &c in callsign.iter().take(n) {
        // A character the font lacks draws as its missing-glyph box, so it is seen.
        text_push_char(b, if (0x20..0x7f).contains(&c) { c } else { b'#' });
    }
    if n == 0 {
        text_push_hex(b, addr, 6);
    }
}

/// Writes the state tags row into `b`, space separated; nothing for a plain tracking
/// target. `r95_unknown` is the uncertain target whose circle could not be drawn.
pub fn tags_text(
    b: &mut TextBuf,
    flags: u16,
    meas_age_s: u16,
    reacquired: bool,
    r95_unknown: bool,
) {
    let mut first = true;
    for (on, tag) in [
        (flags & T_COAST != 0, "CST"),
        (flags & T_MEASUREMENT_OLD != 0, "OLD"),
        (flags & T_MEASUREMENT_AGE_UNKNOWN != 0, "OLD?"),
        (flags & T_UNCERTAIN != 0, "UNC"),
        (flags & T_CS_CONFLICT != 0, "CS?"),
        (flags & T_RADAR_DISAGREES != 0, "RADAR?"),
        (flags & T_MOVE_UNCONFIRMED != 0, "MOV?"),
        (flags & T_IDENTITY_UNCONFIRMED != 0, "ID?"),
        (flags & T_TWO_AIRCRAFT != 0, "2AC?"),
        (flags & T_FLIGHT_PLAN_DOUBT != 0, "FP?"),
        (flags & T_LOW_QUALITY != 0, "LQ"),
        (flags & T_ON_GROUND != 0, "GND"),
        (flags & T_GROUND_UNKNOWN != 0, "GND?"),
        (flags & T_CA_INHIBITED != 0, "CI"),
        (flags & T_R95_CLAMPED != 0, "RCAP"),
        (flags & T_DUPLICATE_CODE != 0, "DUP"),
        (r95_unknown, "R95?"),
        (reacquired, "REACQ"),
    ] {
        if on {
            if !first {
                text_push_char(b, b' ');
            }
            text_push_str(b, tag);
            if tag == "OLD" {
                text_push_char(b, b' ');
                if meas_age_s >= MEAS_AGE_99_PLUS {
                    text_push_str(b, "99+");
                } else {
                    text_push_dec(b, u64::from(meas_age_s), 1);
                }
            }
            first = false;
        }
    }
}

/// Writes the short tag line of an altitude-only or symbol-only block into `b`: the tags of
/// [`DOUBT_FLAGS`] only, in the order of [`tags_text`]. The callsign conflict and the reacquired
/// mark are not here: the first is about a callsign these blocks do not show, the second is drawn
/// as a ring at the symbol. `r95_unknown` is only ever true for an uncertain target, so the line
/// is empty exactly when [`doubt_tags_present`] is false.
pub fn doubt_tags_text(b: &mut TextBuf, flags: u16, meas_age_s: u16, r95_unknown: bool) {
    tags_text(b, flags & DOUBT_FLAGS, meas_age_s, false, r95_unknown);
}

/// The doubts that say the altitude shown may not be the aircraft's own now: it is not a fresh report
/// (`CST`, `OLD nn`, `OLD?`), or its report may be wrong or another aircraft's (`RADAR?`, `MOV?`,
/// `2AC?`, `LQ`). `RADAR?` is a plot of the aircraft's own address outside the gate round its track, in
/// position and height together. The two of [`ALTITUDE_DOUBT_CLAIMS`] make nine. The others are about how wide
/// the position is, the identity, the ground or the conflict alert.
pub const ALTITUDE_DOUBT_FLAGS: u16 = T_COAST
    | T_MEASUREMENT_OLD
    | T_MEASUREMENT_AGE_UNKNOWN
    | T_RADAR_DISAGREES
    | T_MOVE_UNCONFIRMED
    | T_TWO_AIRCRAFT
    | T_LOW_QUALITY;

/// The same among the claims: the address reported from two places (`ADR?`), and radar plots that keep
/// falling outside the aircraft's reports (`POS?`), the reports its altitude comes from.
pub const ALTITUDE_DOUBT_CLAIMS: u8 = CLAIM_ADDRESS | MARK_POSITION_DOUBT;

/// Writes into `b` the tags of a block's tag row that are about the altitude
/// ([`ALTITUDE_DOUBT_FLAGS`], [`ALTITUDE_DOUBT_CLAIMS`]), in the order of the row: what a block of an aircraft in an
/// alert keeps of the row beside its altitude when it has no room for all of it (OA-DSP-085).
pub fn altitude_doubt_tags_text(b: &mut TextBuf, flags: u16, meas_age_s: u16, claims: u8) {
    tags_text(b, flags & ALTITUDE_DOUBT_FLAGS, meas_age_s, false, false);
    claim_tags_text(b, claims & ALTITUDE_DOUBT_CLAIMS);
}

/// The place in the list's text, start and length, of the part about the altitude of the tag row
/// `row`, drawn whole, of an aircraft in an alert ([`altitude_doubt_tags_text`]). It stands after the
/// row's own text and the mark kept there, up to the next mark, and is empty when no tag of the row is
/// about the altitude. `None` for a row with none kept after it.
pub fn altitude_doubts_of(list: &DisplayList, row: usize) -> Option<(u32, u32)> {
    let (&start, &len) = (list.texts.start.get(row)?, list.texts.len.get(row)?);
    let end = usize::try_from(start.checked_add(len)?).ok()?;
    let kept = list.text.get(end..)?.strip_prefix(MORE_MARK)?;
    let part = u32::try_from(kept.find(MORE_MARK)?).ok()?;
    Some((u32::try_from(end + MORE_MARK.len()).ok()?, part))
}

/// Adds the tags of the identity claims and of the position doubt ([`MARK_POSITION_DOUBT`]) to the
/// tag row in `b`, space separated.
pub fn claim_tags_text(b: &mut TextBuf, claims: u8) {
    for (bit, tag) in [
        (CLAIM_ADDRESS, "ADR?"),
        (CLAIM_CALLSIGN, "CS2?"),
        (MARK_POSITION_DOUBT, "POS?"),
    ] {
        if claims & bit != 0 {
            if !text_is_empty(b) {
                text_push_char(b, b' ');
            }
            text_push_str(b, tag);
        }
    }
}

/// True when the tag line of a block has anything to say: [`doubt_tags_present`] or an identity claim.
pub fn doubt_or_claim_present(flags: u16, claims: u8) -> bool {
    doubt_tags_present(flags)
        || claims & (CLAIM_ADDRESS | CLAIM_CALLSIGN | MARK_POSITION_DOUBT) != 0
}

/// The tags [`tags_text`] can write, in its order, then the point-out tag the block adds.
const TAG_WORDS: [&str; 21] = [
    "CST",
    "OLD?",
    "UNC",
    "CS?",
    "RADAR?",
    "MOV?",
    "ID?",
    "2AC?",
    "FP?",
    "LQ",
    "GND",
    "GND?",
    "CI",
    "RCAP",
    "DUP",
    "R95?",
    "REACQ",
    "ADR?",
    "CS2?",
    "POS?",
    POINT_OUT_TAG,
];

/// One tag of a data block: what it says and when. The handbook's tag table is written from
/// these rows (`tools/gen_handbook_ref.py`); `tests/tag_table.rs` draws each row's tag from its bit
/// or its own condition and holds the state tags to the order [`tags_text`] writes them, so the
/// table cannot differ from the code. Rows are kept in the shape that script reads: one literal for
/// each const, strings on one line.
// A7.2: cold struct (a const table of documentation), size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagDoc {
    /// The text drawn.
    pub tag: &'static str,
    /// `state`, `claim`, `coordination` or `alert`.
    pub kind: &'static str,
    /// The [`Target::flags`] bit that sets it; 0 for a tag with another condition.
    pub bit: u16,
    pub means: &'static str,
    /// The requirement that states the tag.
    pub req: &'static str,
}

pub const TAG_CST: TagDoc = TagDoc {
    tag: "CST",
    kind: "state",
    bit: T_COAST,
    means: "The track is coasting: expected reports have been missed.",
    req: "OA-DSP-085",
};
pub const TAG_OLD: TagDoc = TagDoc {
    tag: "OLD nn",
    kind: "state",
    bit: T_MEASUREMENT_OLD,
    means: "The newest measurement is 30 s old or more; nn is the age in whole seconds, 99+ from 100 s.",
    req: "OA-DSP-099",
};
pub const TAG_OLD_UNKNOWN: TagDoc = TagDoc {
    tag: "OLD?",
    kind: "state",
    bit: T_MEASUREMENT_AGE_UNKNOWN,
    means: "The age of the newest measurement is not known; it is never read as fresh.",
    req: "OA-DSP-099",
};
pub const TAG_UNC: TagDoc = TagDoc {
    tag: "UNC",
    kind: "state",
    bit: T_UNCERTAIN,
    means: "The position is uncertain: its 95 % radius is over the tracker's limit.",
    req: "OA-DSP-085",
};
pub const TAG_CS_CONFLICT: TagDoc = TagDoc {
    tag: "CS?",
    kind: "state",
    bit: T_CS_CONFLICT,
    means: "Two different callsigns were heard for the address at one instant; the address is shown in place of the callsign.",
    req: "OA-DSP-085",
};
pub const TAG_RADAR_DISAGREES: TagDoc = TagDoc {
    tag: "RADAR?",
    kind: "state",
    bit: T_RADAR_DISAGREES,
    means: "A radar plot contradicted the track; the track is kept and neither source is declared correct.",
    req: "OA-DSP-085",
};
pub const TAG_MOVE_UNCONFIRMED: TagDoc = TagDoc {
    tag: "MOV?",
    kind: "state",
    bit: T_MOVE_UNCONFIRMED,
    means: "The last position moved further than the prediction allows and no second report has confirmed it.",
    req: "OA-DSP-085",
};
pub const TAG_IDENTITY_UNCONFIRMED: TagDoc = TagDoc {
    tag: "ID?",
    kind: "state",
    bit: T_IDENTITY_UNCONFIRMED,
    means: "The track's key is a radar handle without a confirmed aircraft address.",
    req: "OA-DSP-098",
};
pub const TAG_TWO_AIRCRAFT: TagDoc = TagDoc {
    tag: "2AC?",
    kind: "state",
    bit: T_TWO_AIRCRAFT,
    means:
        "Two radars report different codes on a radar-only track, so it may be two close aircraft.",
    req: "OA-DSP-131",
};
pub const TAG_FLIGHT_PLAN_DOUBT: TagDoc = TagDoc {
    tag: "FP?",
    kind: "state",
    bit: T_FLIGHT_PLAN_DOUBT,
    means: "A flight plan claims the aircraft but is not shown.",
    req: "OA-DSP-098",
};
pub const TAG_LOW_QUALITY: TagDoc = TagDoc {
    tag: "LQ",
    kind: "state",
    bit: T_LOW_QUALITY,
    means: "The latest report applied to the track fails the 14 CFR 91.227 bar.",
    req: "OA-DSP-085",
};
pub const TAG_ON_GROUND: TagDoc = TagDoc {
    tag: "GND",
    kind: "state",
    bit: T_ON_GROUND,
    means: "The aircraft is reported on the ground.",
    req: "OA-DSP-088",
};
pub const TAG_GROUND_UNKNOWN: TagDoc = TagDoc {
    tag: "GND?",
    kind: "state",
    bit: T_GROUND_UNKNOWN,
    means: "Whether the aircraft is on the ground is not known.",
    req: "OA-DSP-088",
};
pub const TAG_CA_INHIBITED: TagDoc = TagDoc {
    tag: "CI",
    kind: "state",
    bit: T_CA_INHIBITED,
    means: "A controller suppressed conflict alert for a pair this aircraft is in; on both blocks of the pair.",
    req: "OA-CA-004",
};
pub const TAG_R95_CLAMPED: TagDoc = TagDoc {
    tag: "RCAP",
    kind: "state",
    bit: T_R95_CLAMPED,
    means: "Conflict alert held the aircraft's 95 % radius to its cap.",
    req: "OA-CA-004",
};
pub const TAG_DUPLICATE_CODE: TagDoc = TagDoc {
    tag: "DUP",
    kind: "state",
    bit: T_DUPLICATE_CODE,
    means: "Another track of the frame squawks the same discrete code, observed within 30 s.",
    req: "OA-DSP-119",
};
pub const TAG_R95_UNKNOWN: TagDoc = TagDoc {
    tag: "R95?",
    kind: "state",
    bit: 0,
    means: "The aircraft is uncertain and its 95 % radius is unknown or cannot be drawn.",
    req: "OA-DSP-085",
};
pub const TAG_REACQUIRED: TagDoc = TagDoc {
    tag: "REACQ",
    kind: "state",
    bit: 0,
    means: "The track was reacquired after a loss; a ring is also drawn at the symbol for a few seconds.",
    req: "OA-DSP-085",
};
pub const TAG_CLAIM_ADDRESS: TagDoc = TagDoc {
    tag: "ADR?",
    kind: "claim",
    bit: 0,
    means: "The aircraft's address is claimed from two places; shown for 60 s.",
    req: "OA-DSP-173",
};
pub const TAG_CLAIM_CALLSIGN: TagDoc = TagDoc {
    tag: "CS2?",
    kind: "claim",
    bit: 0,
    means: "The aircraft's callsign is claimed from two places; shown for 60 s.",
    req: "OA-DSP-173",
};
pub const TAG_POSITION_DOUBT: TagDoc = TagDoc {
    tag: "POS?",
    kind: "check",
    bit: 0,
    means: "Radar plots of the aircraft keep falling outside where its ADS-B reports put it; the track is kept and neither source is declared correct.",
    req: "OA-REG-106",
};
pub const TAG_ISR: TagDoc = TagDoc {
    tag: "ISR",
    kind: "separation",
    bit: 0,
    means: "Increased separation required: where a separation minimum below 5 NM can apply, the aircraft is not eligible for one, so 5 NM applies to it. Written after the blocks are placed, only where it covers nothing.",
    req: "OA-DSP-181",
};
pub const TAG_POINT_OUT: TagDoc = TagDoc {
    tag: "PO",
    kind: "coordination",
    bit: 0,
    means: "A point-out is open between this position and another; not an alert.",
    req: "OA-DSP-141",
};
pub const TAG_CA: TagDoc = TagDoc {
    tag: "CA",
    kind: "alert",
    bit: 0,
    means: "Conflict alert: the aircraft is in an open alert of the least grade, or of an ungraded alert.",
    req: "OA-DSP-174",
};
pub const TAG_CA_BANG: TagDoc = TagDoc {
    tag: "CA!",
    kind: "alert",
    bit: 0,
    means: "Conflict alert of the next grade.",
    req: "OA-DSP-174",
};
pub const TAG_CA_BANG2: TagDoc = TagDoc {
    tag: "CA!!",
    kind: "alert",
    bit: 0,
    means: "Conflict alert of the highest grade.",
    req: "OA-DSP-174",
};
pub const TAG_LA: TagDoc = TagDoc {
    tag: "LA",
    kind: "alert",
    bit: 0,
    means: "Terrain warning: the aircraft has an open minimum safe altitude alert.",
    req: "OA-DSP-095",
};
pub const TAG_ALT: TagDoc = TagDoc {
    tag: "ALT",
    kind: "alert",
    bit: 0,
    means: "Altitude deviation: the aircraft was level at its assigned or interim altitude and left it.",
    req: "OA-DSP-118",
};
pub const TAG_RTE: TagDoc = TagDoc {
    tag: "RTE",
    kind: "alert",
    bit: 0,
    means: "Route deviation: the aircraft's route conformance alert is raised.",
    req: "OA-DSP-126",
};
pub const TAG_SUA: TagDoc = TagDoc {
    tag: "SUA",
    kind: "alert",
    bit: 0,
    means: "Special use airspace: the aircraft is predicted to enter an active special use airspace volume.",
    req: "OA-DIF-015",
};
pub const TAG_MORE: TagDoc = TagDoc {
    tag: "»",
    kind: "mark",
    bit: 0,
    means: "More is not shown for room: ends the last row of a shortened block whose aircraft is in an alert, in both halves of the flash.",
    req: "OA-DSP-085",
};
/// Every tag of a data block: the state tags in the order [`tags_text`] writes them, then the
/// identity claims, the point-out tag, the alert tags and the mark of a shortened block.
pub const TAG_DOCS: [TagDoc; 31] = [
    TAG_CST,
    TAG_OLD,
    TAG_OLD_UNKNOWN,
    TAG_UNC,
    TAG_CS_CONFLICT,
    TAG_RADAR_DISAGREES,
    TAG_MOVE_UNCONFIRMED,
    TAG_IDENTITY_UNCONFIRMED,
    TAG_TWO_AIRCRAFT,
    TAG_FLIGHT_PLAN_DOUBT,
    TAG_LOW_QUALITY,
    TAG_ON_GROUND,
    TAG_GROUND_UNKNOWN,
    TAG_CA_INHIBITED,
    TAG_R95_CLAMPED,
    TAG_DUPLICATE_CODE,
    TAG_R95_UNKNOWN,
    TAG_REACQUIRED,
    TAG_CLAIM_ADDRESS,
    TAG_CLAIM_CALLSIGN,
    TAG_POSITION_DOUBT,
    TAG_ISR,
    TAG_POINT_OUT,
    TAG_CA,
    TAG_CA_BANG,
    TAG_CA_BANG2,
    TAG_LA,
    TAG_ALT,
    TAG_RTE,
    TAG_SUA,
    TAG_MORE,
];

/// The character that ends the last row of a block the placer shortened though its aircraft is in an
/// alert: more is not shown, for want of room (OA-DSP-085). Nothing else on the scope draws it.
pub const MORE_MARK: &str = "»";

/// `line` without the [`MORE_MARK`] a shortened block's last row ends in.
pub fn without_more_mark(line: &str) -> &str {
    line.strip_suffix(MORE_MARK).unwrap_or(line)
}

/// True when `word` is the age that follows `OLD`: whole seconds 30 to 99, or `99+`.
fn is_old_age_word(word: &str) -> bool {
    match word.as_bytes() {
        [b'9', b'9', b'+'] => true,
        [b'3'..=b'9', units] => units.is_ascii_digit(),
        _ => false,
    }
}

/// True when `line` is a tag line: one or more tags of [`tags_text`] and nothing else. A placer
/// that sees only drawn text uses this to find the tag row of a block. The [`MORE_MARK`] a shortened
/// block's last row ends in is no part of the line.
pub fn is_tag_line(line: &str) -> bool {
    let line = without_more_mark(line);
    // `OLD` is a tag only with its age word after it.
    let mut after_old = false;
    let all_tags = line.split(' ').all(|word| {
        let ok = if after_old {
            is_old_age_word(word)
        } else {
            word == "OLD" || TAG_WORDS.contains(&word)
        };
        after_old = !after_old && word == "OLD";
        ok
    });
    !line.is_empty() && all_tags && !after_old
}

fn add(p: (i32, i32), dx: i32, dy: i32) -> (i32, i32) {
    (p.0.saturating_add(dx), p.1.saturating_add(dy))
}

/// Pixel radius (1/16) of a circle of true radius `metres` about the target: the screen distance
/// from the target to the point `metres` east of it, and whether it was clamped to the largest the
/// display list takes (counted by the caller).
fn true_radius16(
    proj: &Projection,
    ell: &Ellipsoid,
    here: (i32, i32),
    at: LatLon,
    metres: f64,
) -> Option<(i32, bool)> {
    let east = ell.direct(at, 90.0, metres).ok()?.position;
    let (lat, lon) = (to_e7(east.lat())?, to_e7(east.lon())?);
    let p = project(proj, lat, lon)?;
    let d = oa_math::hypot(f64::from(p.0 - here.0), f64::from(p.1 - here.1));
    let max = f64::from(1 << 28);
    let r = oa_ieee::round(d);
    d.is_finite()
        .then_some((oa_math::min_f64(r, max) as i32, r > max))
}

fn to_e7(deg: f64) -> Option<i32> {
    let v = oa_ieee::round(deg * 1e7);
    (v.is_finite() && v.abs() <= 1.8e9).then_some(v as i32)
}

/// Where a position is on the map (N6): a position that is not on the globe, or does not project,
/// is its own answer and never the edge of the scope.
// A7.2: cold struct, size guard waived (one per target, on the stack).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapPos {
    /// Not a latitude and longitude (outside 90 and 180 degrees).
    Invalid,
    /// A valid position the projection cannot place.
    Unprojectable,
    /// Placed, but off the screen or under the legend strip.
    Off,
    /// On the map area, 1/16 pixel.
    On((i32, i32)),
}

/// Classifies a position against the map area (see [`MapPos`]).
pub fn map_position(proj: &Projection, lat_e7: i32, lon_e7: i32) -> MapPos {
    if !position_valid(lat_e7, lon_e7) {
        return MapPos::Invalid;
    }
    let Some((x, y)) = project(proj, lat_e7, lon_e7) else {
        return MapPos::Unprojectable;
    };
    let (xl, yl) = (i64::from(x), i64::from(y));
    let on = xl >= 0
        && xl <= i64::from(proj.width) * 16
        && yl >= i64::from(proj.top_inset) * 16
        && yl <= i64::from(proj.height) * 16;
    if on {
        MapPos::On((x, y))
    } else {
        MapPos::Off
    }
}

/// True when a position projects onto the map area: on the screen and not under the legend
/// strip. What [`build_traffic`] counts as drawn.
pub fn on_map(proj: &Projection, lat_e7: i32, lon_e7: i32) -> bool {
    matches!(map_position(proj, lat_e7, lon_e7), MapPos::On(_))
}

/// What became of a target's velocity vector.
// A7.2: cold struct, size guard waived (one per target, on the stack).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vector {
    /// No velocity, no speed or no vector minutes: nothing to draw, nothing lost.
    Absent,
    /// The track is outside [0, 3600).
    BadTrack,
    /// The geodesic or the projection failed.
    Failed,
    /// The screen end, 1/16 pixel.
    End((i32, i32)),
}

fn vector_end(
    proj: &Projection,
    ell: &Ellipsoid,
    at: Option<LatLon>,
    track_ddeg: u16,
    gs_dkt: u16,
    minutes: f64,
) -> Vector {
    if track_ddeg == NO_U16 || gs_dkt == NO_U16 {
        return Vector::Absent;
    }
    if track_ddeg >= 3600 {
        return Vector::BadTrack;
    }
    // Knots times minutes over sixty is nautical miles.
    let metres = f64::from(gs_dkt) / 10.0 * minutes / 60.0 * 1852.0;
    if metres <= 0.0 {
        return Vector::Absent;
    }
    let end = at
        .and_then(|a| ell.direct(a, f64::from(track_ddeg) / 10.0, metres).ok())
        .map(|d| d.position)
        .and_then(|p| project(proj, to_e7(p.lat())?, to_e7(p.lon())?));
    end.map_or(Vector::Failed, Vector::End)
}

/// One square outline of half-size `h` pixels about `c`.
fn square(l: &mut DisplayList, c: (i32, i32), h: i32, ink: u8) -> Result<(), DisplayError> {
    let (a, b, d, e) = (
        add(c, -px(h), -px(h)),
        add(c, px(h), -px(h)),
        add(c, px(h), px(h)),
        add(c, -px(h), px(h)),
    );
    for (p, q) in [(a, b), (b, d), (d, e), (e, a)] {
        push_line(l, p, q, ink, LAYER_SYMBOL)?;
    }
    Ok(())
}

/// One diamond outline of half-size `h` pixels about `c`.
fn diamond(l: &mut DisplayList, c: (i32, i32), h: i32, ink: u8) -> Result<(), DisplayError> {
    let (n, e, s, w) = (
        add(c, 0, -px(h)),
        add(c, px(h), 0),
        add(c, 0, px(h)),
        add(c, -px(h), 0),
    );
    for (p, q) in [(n, e), (e, s), (s, w), (w, n)] {
        push_line(l, p, q, ink, LAYER_SYMBOL)?;
    }
    Ok(())
}

/// Radius, in pixels, of the dashed outline of a target whose data block could not be placed. It
/// is the half-size of the symbol's own footprint (nine pixels up and left of the centre), so the
/// mark stays inside the box the placer already treats as the symbol.
pub const UNPLACED_MARK_HALF: i32 = 9;
/// Dashes of the outline: the dashes of an alert ring.
pub const UNPLACED_MARK_LINES: usize = crate::core::alert_markers::ALERT_DASHES_PER_RING;

/// Draws the dashed outline of the target at `center` (1/16 pixel): the way a target whose data
/// block could not be placed shows that the block held a doubt. It is the dashed ring of the alert
/// markers (`alert_markers::push_dashed_ring`: every other 15 degree arc, as a chord) of radius
/// [`UNPLACED_MARK_HALF`], in the target colour on the symbol layer. It adds [`UNPLACED_MARK_LINES`]
/// lines, which [`traffic_caps`] reserves per target.
pub fn push_unplaced_mark(l: &mut DisplayList, center: (i32, i32)) -> Result<(), DisplayError> {
    crate::core::alert_markers::push_dashed_ring(
        l,
        center,
        px(UNPLACED_MARK_HALF),
        palette::TARGET,
        LAYER_SYMBOL,
    )
}

/// The scalar columns of target `i`; `None` when a column is shorter than the others (which the
/// private columns make impossible, and which is counted if it ever happens).
// A7.2: cold struct, size guard waived (one per target on the stack, not held in quantity).
#[derive(Clone, Copy)]
struct Scalars {
    lat: i32,
    lon: i32,
    alt: i32,
    addr: u32,
    ident: u16,
    ident_age_s: u32,
    ident_state: u8,
    r95: f32,
    callsign: [u8; 8],
    track: u16,
    gs: u16,
    reacq_age: u16,
    meas_age_s: u16,
    flags: u16,
    vrate: i16,
    trail_len: u8,
}

fn scalars_at(s: &TargetSet, i: usize) -> Option<Scalars> {
    Some(Scalars {
        lat: *s.lat_e7.get(i)?,
        lon: *s.lon_e7.get(i)?,
        alt: *s.alt_ft.get(i)?,
        addr: *s.addr.get(i)?,
        ident: *s.ident.get(i)?,
        ident_age_s: *s.ident_age_s.get(i)?,
        ident_state: *s.ident_state.get(i)?,
        r95: *s.r95_m.get(i)?,
        callsign: *s.callsign.get(i)?,
        track: *s.track_ddeg.get(i)?,
        gs: *s.gs_dkt.get(i)?,
        reacq_age: *s.reacq_age_s.get(i)?,
        meas_age_s: *s.meas_age_s.get(i)?,
        flags: *s.flags.get(i)?,
        vrate: *s.vrate_fpm.get(i)?,
        trail_len: *s.trail_len.get(i)?,
    })
}

/// How the rows of one block are drawn. A7.2: cold struct.
#[derive(Clone, Copy)]
struct RowStyle {
    ink: u8,
    align: u8,
    bpx: u8,
    /// The aircraft is in an alert: [`MORE_MARK`] is kept, not drawn, after the text of each row,
    /// for the placer to end the last row with when it has to shorten the block.
    alerted: bool,
}

/// Pushes the text in `tb` as one line of a block at `at_b` and moves `at_b` down a line; an empty
/// text is skipped, and a clipped one is counted.
fn block_line(
    l: &mut DisplayList,
    at_b: &mut (i32, i32),
    tb: &TextBuf,
    row: RowStyle,
    stats: &mut TrafficStats,
) -> Result<(), DisplayError> {
    if text_clipped(tb) {
        stats.text_clipped += 1;
    }
    if text_is_empty(tb) {
        return Ok(());
    }
    push_text(
        l,
        *at_b,
        row.bpx,
        row.align,
        row.ink,
        LAYER_BLOCK,
        text_str(tb),
    )?;
    if row.alerted {
        push_spare_text(l, MORE_MARK)?;
    }
    *at_b = add(*at_b, 0, px(block_pitch(row.bpx)));
    Ok(())
}

/// Keeps, not drawn, after the tag row just drawn for an aircraft in an alert the part of it that
/// is about the altitude ([`altitude_doubt_tags_text`]; nothing when no tag is) and [`MORE_MARK`],
/// for the placer ([`altitude_doubts_of`]). A block with no tag row (`tags` is empty) has none.
fn keep_altitude_doubts(
    l: &mut DisplayList,
    tags: &TextBuf,
    target: &Scalars,
    extras: &BlockExtras<'_>,
) -> Result<(), DisplayError> {
    if text_is_empty(tags) || !extras.alerted() {
        return Ok(());
    }
    let mut part = text_new();
    altitude_doubt_tags_text(&mut part, target.flags, target.meas_age_s, extras.claims);
    push_spare_text(l, text_str(&part))?;
    push_spare_text(l, MORE_MARK)
}

fn mode_a_text(b: &mut TextBuf, code: u16, age_s: u32, state: u8) {
    match state {
        IDENT_CONFLICT => text_push_str(b, "MODE A CONFLICT"),
        IDENT_OBSERVED => {
            text_push_str(b, "MODE A ");
            let mut digits = [b'0'; 4];
            let mut value = code;
            for slot in digits.iter_mut().rev() {
                *slot += (value & 7) as u8;
                value >>= 3;
            }
            for digit in digits {
                text_push_char(b, digit);
            }
            text_push_str(b, " AGE ");
            if age_s == u32::MAX {
                text_push_str(b, ">MAX");
            } else {
                text_push_dec(b, u64::from(age_s), 0);
            }
            text_push_char(b, b's');
        }
        IDENT_UNKNOWN => {}
        _ => text_push_str(b, "MODE A INVALID"),
    }
}

fn validate_block_policy(
    set: &TargetSet,
    policy: Option<&[TrafficBlockPolicy]>,
) -> Result<(), DisplayError> {
    let Some(policy) = policy else { return Ok(()) };
    if policy.len() > MAX_TARGETS
        || policy.windows(2).any(|pair| {
            pair.first()
                .zip(pair.get(1))
                .is_some_and(|(left, right)| left.address >= right.address)
        })
    {
        return Err(DisplayError::BadView(
            "traffic block policy is not strictly address-sorted",
        ));
    }
    for (index, &address) in set.addr.iter().enumerate() {
        let Some(entry) = policy
            .binary_search_by_key(&address, |entry| entry.address)
            .ok()
            .and_then(|position| policy.get(position))
        else {
            return Err(DisplayError::BadView("traffic block policy omits a target"));
        };
        let altitude = set.alt_ft.get(index).copied().ok_or(DisplayError::BadView(
            "traffic altitude column is shorter than the address column",
        ))?;
        match entry.detail {
            TrafficBlockDetail::Full if entry.flight_callsign.is_some() => {}
            TrafficBlockDetail::AltitudeOnly
                if altitude != NO_ALT && entry.flight_callsign.is_none() => {}
            TrafficBlockDetail::SymbolOnly
                if altitude == NO_ALT && entry.flight_callsign.is_none() => {}
            TrafficBlockDetail::AltitudeOnly | TrafficBlockDetail::SymbolOnly => {
                return Err(DisplayError::BadView(
                    "traffic block detail disagrees with the altitude sentinel",
                ));
            }
            TrafficBlockDetail::Full => {
                return Err(DisplayError::BadView(
                    "full traffic block has no current flight callsign binding",
                ));
            }
        }
    }
    Ok(())
}

/// The word for an emergency code: for an observed code, the word; for a same-time conflict whose
/// `ident` is the emergency code among the conflicting ones, the word with `?`. `None` for every
/// other code, and for an unknown identity (an unknown never reads as an emergency, nor as safe).
pub fn emergency_word(ident: u16, ident_state: u8) -> Option<&'static str> {
    match (ident_state, ident) {
        (IDENT_OBSERVED, SQUAWK_HIJACK) => Some(EMERGENCY_HIJACK),
        (IDENT_OBSERVED, SQUAWK_RADIO_FAILURE) => Some(EMERGENCY_RADIO),
        (IDENT_OBSERVED, SQUAWK_EMERGENCY) => Some(EMERGENCY_GENERAL),
        (IDENT_OBSERVED, SQUAWK_UAS_LOST_LINK) => Some(EMERGENCY_LINK),
        (IDENT_OBSERVED, SQUAWK_GENERAL_AND_RADIO) => Some(EMERGENCY_GENERAL_RADIO),
        (IDENT_OBSERVED, SQUAWK_GENERAL_AND_LINK) => Some(EMERGENCY_GENERAL_LINK),
        (IDENT_CONFLICT, SQUAWK_HIJACK) => Some(EMERGENCY_HIJACK_CONFLICT),
        (IDENT_CONFLICT, SQUAWK_RADIO_FAILURE) => Some(EMERGENCY_RADIO_CONFLICT),
        (IDENT_CONFLICT, SQUAWK_EMERGENCY) => Some(EMERGENCY_GENERAL_CONFLICT),
        (IDENT_CONFLICT, SQUAWK_UAS_LOST_LINK) => Some(EMERGENCY_LINK_CONFLICT),
        _ => None,
    }
}

/// The word drawn for a target: the one of the emergency the engine states for it beyond its own
/// code (`stated`, as an observed code), else the word of its own code.
fn target_emergency_word(target: &Scalars, stated: Option<u16>) -> Option<&'static str> {
    stated
        .and_then(|code| emergency_word(code, IDENT_OBSERVED))
        .or_else(|| emergency_word(target.ident, target.ident_state))
}

/// Draws the emergency word, if the target has one, in the alert colour at a fixed offset from the
/// symbol. It is drawn at every block detail level and is not part of the block, so a block that
/// is moved, shortened or not placed does not take it away.
fn draw_emergency_word(
    list: &mut DisplayList,
    center: (i32, i32),
    target: &Scalars,
    stated: Option<u16>,
    bpx: u8,
) -> Result<(), DisplayError> {
    let Some(word) = target_emergency_word(target, stated) else {
        return Ok(());
    };
    push_text(
        list,
        add(center, -px(EMERGENCY_DX), px(EMERGENCY_DY)),
        bpx,
        ALIGN_RIGHT,
        palette::ALERT,
        LAYER_EMERGENCY,
        word,
    )
}

/// The tag of an altitude deviation. GUESS: the repository's ERAM references name no text for a
/// level-bust tag, so this is a placeholder to be replaced by the ERAM one.
const ALT_DEVIATION_TAG: &str = "ALT";

/// The tag of a route deviation (OA-DSP-126). GUESS: no ERAM reference names a text for it; our
/// own placeholder, as for `ALT`.
const ROUTE_DEVIATION_TAG: &str = "RTE";

/// The tag of a predicted entry into a special use airspace volume (OA-DIF-015). GUESS: the
/// repository's ERAM references name no data block text for it; our own short placeholder.
const SUA_TAG: &str = "SUA";

/// True when `word` is an alert tag as [`alert_tags_text`] writes them: a conflict alert's tag of any
/// grade ([`CA_TAGS`]), `LA`, or the altitude, route or airspace tag.
pub fn is_alert_tag(word: &str) -> bool {
    CA_TAGS.contains(&word)
        || matches!(
            word,
            "LA" | ALT_DEVIATION_TAG | ROUTE_DEVIATION_TAG | SUA_TAG
        )
}

/// True when `line` is a row of alert tags ([`is_alert_tag`]), single-spaced, and nothing else but the
/// [`MORE_MARK`] of a shortened block.
pub fn is_alert_tag_line(line: &str) -> bool {
    let line = without_more_mark(line);
    !line.is_empty() && line.split(' ').all(is_alert_tag)
}

/// The alert tags as the row of text above the block, or an empty text for a block with no alert. A
/// tag the flash has out is blanks in its place, so the row is as long, the block as large and every
/// tag where it was in both halves (OA-DSP-101). Whether any tag shows in this frame, and whether the
/// altitude-deviation tag does.
fn alert_tags_text(b: &mut TextBuf, mark: Option<&BlockAlertMark>, flash: Flash) -> (bool, bool) {
    let Some(mark) = mark else {
        return (false, false);
    };
    let (mut shown, mut altitude) = (false, false);
    let ca_tag = CA_TAGS
        .get(usize::from(mark.conflict_grade))
        .copied()
        .unwrap_or("CA");
    for (state, tag) in [
        (mark.conflict, ca_tag),
        (mark.terrain, "LA"),
        (mark.altitude, ALT_DEVIATION_TAG),
        (mark.route, ROUTE_DEVIATION_TAG),
        (mark.sua, SUA_TAG),
    ] {
        if state == AlertState::None {
            continue;
        }
        if !text_is_empty(b) {
            text_push_char(b, b' ');
        }
        if state == AlertState::Unacknowledged && flash == Flash::Off {
            for _ in 0..tag.len() {
                text_push_char(b, b' ');
            }
        } else {
            text_push_str(b, tag);
            shown = true;
            altitude |= tag == ALT_DEVIATION_TAG;
        }
    }
    (shown, altitude)
}

#[allow(clippy::too_many_arguments)]
fn draw_data_block(
    list: &mut DisplayList,
    target: Scalars,
    detail: TrafficBlockDetail,
    reacquired: bool,
    no_circle: bool,
    extras: BlockExtras<'_>,
    stats: &mut TrafficStats,
) -> Result<Option<usize>, DisplayError> {
    let mut at = extras.place.anchor;
    let align = extras.place.align;
    let bpx = extras.block_px;
    let mut text = text_new();
    let row = RowStyle {
        ink: extras.ink(),
        align,
        bpx,
        alerted: extras.alerted(),
    };
    // The alert tags are the first row of the block, a line above it, at every detail level.
    let (tag_shown, altitude_tag) = alert_tags_text(&mut text, extras.alert, extras.flash);
    if !text_is_empty(&text) {
        push_text(
            list,
            add(at, 0, -px(block_pitch(bpx))),
            bpx,
            align,
            palette::ALERT,
            LAYER_BLOCK,
            text_str(&text),
        )?;
        push_spare_text(list, MORE_MARK)?;
        stats.alert_tags = stats.alert_tags.saturating_add(u32::from(tag_shown));
        if altitude_tag {
            stats.altitude_deviation_tracks = stats.altitude_deviation_tracks.saturating_add(1);
        }
        text_clear(&mut text);
    }
    if detail == TrafficBlockDetail::SymbolOnly {
        // No altitude and no flight view: only the doubt tags, when there are any.
        doubt_tags_text(&mut text, target.flags, target.meas_age_s, no_circle);
        claim_tags_text(&mut text, extras.claims);
        let tag_row = (!text_is_empty(&text)).then_some(list.texts.x.len());
        block_line(list, &mut at, &text, row, stats)?;
        return Ok(tag_row);
    }
    if detail == TrafficBlockDetail::Full {
        ident_text(
            &mut text,
            &target.callsign,
            target.addr,
            target.flags & T_CS_CONFLICT != 0,
        );
        if extras.mark {
            text_push_char(&mut text, UNKNOWN_OWNER_MARK);
        }
        block_line(list, &mut at, &text, row, stats)?;
        text_clear(&mut text);
    }
    let clamps = altitude_line_text(&mut text, target.alt, target.vrate, extras.assigned);
    stats.alt_display_clamped = stats.alt_display_clamped.saturating_add(clamps);
    if extras.mark && detail != TrafficBlockDetail::Full {
        text_push_char(&mut text, UNKNOWN_OWNER_MARK);
    }
    block_line(list, &mut at, &text, row, stats)?;
    text_clear(&mut text);
    // A track another position owns has the limited block: callsign, altitude and the tags.
    let limited = extras.owner == Some(Ownership::NotOwned);
    // The tags come right after the altitude, before line 3 and the Mode A line, so that a placer
    // that has to shorten the block can keep the callsign, the altitude and the tags and drop the
    // rest without moving a tag. A block with no tags has no such row, and line 3 is the third.
    if detail == TrafficBlockDetail::Full {
        tags_text(
            &mut text,
            target.flags,
            target.meas_age_s,
            reacquired,
            no_circle,
        );
    } else {
        doubt_tags_text(&mut text, target.flags, target.meas_age_s, no_circle);
    }
    claim_tags_text(&mut text, extras.claims);
    if extras.pointout {
        if !text_is_empty(&text) {
            text_push_char(&mut text, b' ');
        }
        text_push_str(&mut text, POINT_OUT_TAG);
    }
    let tag_row = (!text_is_empty(&text)).then_some(list.texts.x.len());
    block_line(list, &mut at, &text, row, stats)?;
    keep_altitude_doubts(list, &text, &target, &extras)?;
    text_clear(&mut text);
    // Line 3 of a full block: the computer ID and the ground speed.
    if detail == TrafficBlockDetail::Full && !limited {
        if cid_gs_text(&mut text, target.addr, target.gs) {
            stats.gs_display_clamped = stats.gs_display_clamped.saturating_add(1);
        }
        block_line(list, &mut at, &text, row, stats)?;
        text_clear(&mut text);
    }
    if detail == TrafficBlockDetail::Full && !limited {
        mode_a_text(
            &mut text,
            target.ident,
            target.ident_age_s,
            target.ident_state,
        );
        block_line(list, &mut at, &text, row, stats)?;
    }
    Ok(tag_row)
}

/// Drops one leading zero of a field read as a number of hundreds of feet: ERAM writes an assigned altitude of 9,000
/// ft as `90C` (NTSB ERA20LA315 Figure 4) where the product writes `090C`.
fn without_leading_zero(b: &mut TextBuf) {
    text_drop_leading_zero(b);
}

/// The data block of the ERAM look. A full block, for a track this position owns or is handed, is four lines
/// (FEWS II 1.2.2.2, TC-12/62 p.13, NTSB ERA20LA315 Figure 4): the callsign; the altitude field; the computer ID and
/// the ground speed, or `CST` while the track coasts (ERA20LA315 Figure 7); the destination. A limited block, for a
/// track another position owns, is two (TC-12/62 p.13, ERA20LA315 Figure 4): the callsign and the Mode C altitude
/// in three digits, with no trend arrow. Ours, not read from a source: the doubt tags row that follows the altitude,
/// the `PO` tag, the Mode A line when two codes conflict, a destination that is not known leaving no fourth line,
/// and the computer ID, which is the product's own hash of the address. The alert tag row is the product's.
/// Returns the text row of the tags, when the block has one.
fn draw_eram_block(
    list: &mut DisplayList,
    target: Scalars,
    detail: TrafficBlockDetail,
    reacquired: bool,
    no_circle: bool,
    extras: BlockExtras<'_>,
    stats: &mut TrafficStats,
) -> Result<Option<usize>, DisplayError> {
    let mut at = extras.place.anchor;
    let align = extras.place.align;
    let bpx = extras.block_px;
    let mut text = text_new();
    let row = RowStyle {
        ink: extras.ink(),
        align,
        bpx,
        alerted: extras.alerted(),
    };
    let (tag_shown, altitude_tag) = alert_tags_text(&mut text, extras.alert, extras.flash);
    if !text_is_empty(&text) {
        push_text(
            list,
            add(at, 0, -px(block_pitch(bpx))),
            bpx,
            align,
            palette::ALERT,
            LAYER_BLOCK,
            text_str(&text),
        )?;
        push_spare_text(list, MORE_MARK)?;
        stats.alert_tags = stats.alert_tags.saturating_add(u32::from(tag_shown));
        if altitude_tag {
            stats.altitude_deviation_tracks = stats.altitude_deviation_tracks.saturating_add(1);
        }
        text_clear(&mut text);
    }
    if detail == TrafficBlockDetail::SymbolOnly {
        doubt_tags_text(&mut text, target.flags, target.meas_age_s, no_circle);
        claim_tags_text(&mut text, extras.claims);
        let tag_row = (!text_is_empty(&text)).then_some(list.texts.x.len());
        block_line(list, &mut at, &text, row, stats)?;
        return Ok(tag_row);
    }
    let limited = extras.owner == Some(Ownership::NotOwned);
    if detail == TrafficBlockDetail::Full {
        ident_text(
            &mut text,
            &target.callsign,
            target.addr,
            target.flags & T_CS_CONFLICT != 0,
        );
        if extras.mark {
            text_push_char(&mut text, UNKNOWN_OWNER_MARK);
        }
        block_line(list, &mut at, &text, row, stats)?;
        text_clear(&mut text);
    }
    if limited {
        let clamped = alt_text(&mut text, target.alt);
        stats.alt_display_clamped = stats.alt_display_clamped.saturating_add(u32::from(clamped));
    } else {
        let clamps = altitude_line_text(&mut text, target.alt, target.vrate, extras.assigned);
        stats.alt_display_clamped = stats.alt_display_clamped.saturating_add(clamps);
        without_leading_zero(&mut text);
    }
    if extras.mark && detail != TrafficBlockDetail::Full {
        text_push_char(&mut text, UNKNOWN_OWNER_MARK);
    }
    block_line(list, &mut at, &text, row, stats)?;
    text_clear(&mut text);
    // The coast word is on the third line, so the tags row leaves it out.
    let coast = target.flags & T_COAST != 0;
    if detail == TrafficBlockDetail::Full && !limited {
        tags_text(
            &mut text,
            target.flags & !T_COAST,
            target.meas_age_s,
            reacquired,
            no_circle,
        );
    } else {
        doubt_tags_text(&mut text, target.flags, target.meas_age_s, no_circle);
    }
    claim_tags_text(&mut text, extras.claims);
    if extras.pointout {
        if !text_is_empty(&text) {
            text_push_char(&mut text, b' ');
        }
        text_push_str(&mut text, POINT_OUT_TAG);
    }
    let tag_row = (!text_is_empty(&text)).then_some(list.texts.x.len());
    block_line(list, &mut at, &text, row, stats)?;
    keep_altitude_doubts(list, &text, &target, &extras)?;
    text_clear(&mut text);
    if detail == TrafficBlockDetail::Full && !limited {
        for c in cid_of(target.addr) {
            text_push_char(&mut text, c);
        }
        text_push_char(&mut text, b' ');
        if coast {
            text_push_str(&mut text, "CST");
        } else if gs_text(&mut text, target.gs) {
            stats.gs_display_clamped = stats.gs_display_clamped.saturating_add(1);
        }
        block_line(list, &mut at, &text, row, stats)?;
        text_clear(&mut text);
        if let Some(dest) = extras.destination {
            for c in dest.iter().take_while(|&&c| c != 0) {
                text_push_char(&mut text, *c);
            }
            block_line(list, &mut at, &text, row, stats)?;
            text_clear(&mut text);
        }
        if target.ident_state == IDENT_CONFLICT {
            mode_a_text(
                &mut text,
                target.ident,
                target.ident_age_s,
                target.ident_state,
            );
            block_line(list, &mut at, &text, row, stats)?;
        }
    }
    Ok(tag_row)
}

fn draw_target_markers(
    list: &mut DisplayList,
    geo: (&Projection, &Ellipsoid),
    center: (i32, i32),
    target: Scalars,
    style: &TrafficStyle,
    extras: &BlockExtras<'_>,
    stats: &mut TrafficStats,
) -> Result<bool, DisplayError> {
    let ink = extras.ink();
    let (proj, ellipsoid) = geo;
    let coast = target.flags & T_COAST != 0;
    let uncertain = target.flags & T_UNCERTAIN != 0;
    let reacquired = target.reacq_age != NO_REACQ && target.reacq_age < style.reacquired_s;
    let at = LatLon::new(f64::from(target.lat) * 1e-7, f64::from(target.lon) * 1e-7).ok();
    let half = if uncertain {
        diamond(list, center, DIAMOND_HALF, ink)?;
        DIAMOND_HALF
    } else {
        square(list, center, SQUARE_HALF, ink)?;
        SQUARE_HALF
    };
    if coast {
        push_line(
            list,
            add(center, -px(half), -px(half)),
            add(center, px(half), px(half)),
            ink,
            LAYER_SYMBOL,
        )?;
        push_line(
            list,
            add(center, -px(half), px(half)),
            add(center, px(half), -px(half)),
            ink,
            LAYER_SYMBOL,
        )?;
        stats.coasting = stats.coasting.saturating_add(1);
    } else {
        push_rect(
            list,
            add(center, -8, -8),
            add(center, 8, 8),
            ink,
            LAYER_SYMBOL,
        )?;
    }
    if let Some(source) = extras.source {
        let tick = match source {
            TrackSource::AdsbOnly => {
                stats.adsb_only_tracks += 1;
                -(half + SOURCE_TICK_PX)
            }
            TrackSource::BeaconOnly => {
                stats.beacon_only_tracks += 1;
                half + SOURCE_TICK_PX
            }
        };
        push_line(
            list,
            add(center, 0, px(i32::signum(tick) * half)),
            add(center, 0, px(tick)),
            ink,
            LAYER_SYMBOL,
        )?;
    }
    let mut no_circle = false;
    if uncertain {
        stats.uncertain = stats.uncertain.saturating_add(1);
        if target.r95.is_finite() && target.r95 > 0.0 {
            match at.and_then(|position| {
                true_radius16(proj, ellipsoid, center, position, f64::from(target.r95))
            }) {
                Some((radius, clamped)) => {
                    stats.circle_radius_clamped = stats
                        .circle_radius_clamped
                        .saturating_add(u32::from(clamped));
                    push_circle(list, center, radius, ink, LAYER_SYMBOL)?;
                }
                None => {
                    stats.circle_failed = stats.circle_failed.saturating_add(1);
                    no_circle = true;
                }
            }
        } else {
            stats.r95_unknown = stats.r95_unknown.saturating_add(1);
            no_circle = true;
        }
    }
    if reacquired {
        push_circle(list, center, px(REACQ_RADIUS), palette::ALERT, LAYER_SYMBOL)?;
        stats.reacquired = stats.reacquired.saturating_add(1);
    }
    Ok(no_circle)
}

/// Appends the traffic of `set` to `l` (it does not clear the list). `ell` is the WGS-84
/// ellipsoid, built once by the caller. Targets are drawn in set order. On an error the list is
/// left faulted and will not be drawn. Allocates nothing.
pub fn build_traffic(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
) -> Result<TrafficStats, DisplayError> {
    build_traffic_with_policy(l, proj, ell, set, st, None)
}

/// Appends traffic with an optional current-frame block policy. `None` preserves the generic
/// renderer's historic full-block behavior. A supplied policy must be strictly address-sorted,
/// unique, and cover every target in `set`; altitude-only and symbol-only modes must agree with
/// the target's actual altitude sentinel.
pub fn build_traffic_with_policy(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    policy: Option<&[TrafficBlockPolicy]>,
) -> Result<TrafficStats, DisplayError> {
    build_traffic_inner(
        l,
        proj,
        ell,
        set,
        st,
        None,
        BlockMarks {
            policy,
            ..BlockMarks::default()
        },
    )
}

/// [`build_traffic`] that also says who owns each track: `ownership` is strictly increasing by address
/// and may leave a track out, which is then of unknown ownership. An empty list draws exactly what
/// [`build_traffic`] draws.
pub fn build_traffic_owned(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    ownership: &[BlockOwnership],
) -> Result<TrafficStats, DisplayError> {
    build_traffic_inner(
        l,
        proj,
        ell,
        set,
        st,
        None,
        BlockMarks {
            ownership,
            ..BlockMarks::default()
        },
    )
}

/// [`build_traffic_owned`] with the alert tags (`CA`, `LA`) of `alerts`, which must be strictly
/// increasing by address: a tag in the alert colour in the first row of each marked aircraft's
/// block. Every marked block is drawn and tagged; no tag is dropped for want of room.
pub fn build_traffic_alerted(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    ownership: &[BlockOwnership],
    alerts: &[BlockAlertMark],
) -> Result<TrafficStats, DisplayError> {
    build_traffic_inner(
        l,
        proj,
        ell,
        set,
        st,
        None,
        BlockMarks {
            ownership,
            alerts,
            ..BlockMarks::default()
        },
    )
}

/// [`build_traffic_alerted`] in `look`, with the destinations the ERAM look's full blocks name on their last line.
/// In the product look it draws what [`build_traffic_alerted`] draws.
pub fn build_traffic_looked(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    blocks: LookedBlocks<'_>,
) -> Result<TrafficStats, DisplayError> {
    build_traffic_inner(
        l,
        proj,
        ell,
        set,
        st,
        None,
        BlockMarks {
            ownership: blocks.ownership,
            alerts: blocks.alerts,
            look: blocks.look,
            destinations: blocks.destinations,
            notice_px: blocks.notice_px,
            ..BlockMarks::default()
        },
    )
}

/// What [`build_traffic_looked`] gives the blocks: who owns each track, the alert tags, the look and the destinations.
#[derive(Clone, Copy)]
pub struct LookedBlocks<'a> {
    pub ownership: &'a [BlockOwnership],
    pub alerts: &'a [BlockAlertMark],
    pub look: Look,
    pub destinations: &'a [BlockDestination],
    /// Text size of the notices at the bottom left; `None` is [`NOTICE_SIZE`].
    pub notice_px: Option<u8>,
}

/// [`build_traffic_with_policy`] that also records, in `spans`, the text rows of each target's
/// data block. `spans` keeps the capacity it was made with.
pub fn build_traffic_spans(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    policy: Option<&[TrafficBlockPolicy]>,
    spans: &mut BlockSpans,
) -> Result<TrafficStats, DisplayError> {
    build_traffic_inner(
        l,
        proj,
        ell,
        set,
        st,
        Some(spans),
        BlockMarks {
            policy,
            ..BlockMarks::default()
        },
    )
}

/// [`build_traffic_spans`] with what a frame adds to the blocks ([`BlockMarks`]): the block policy,
/// a red `CA` or `LA` at the top left of each marked aircraft's block (the tag row is the first row
/// of the block's span), assigned altitudes, ownership and leaders. Entries naming an aircraft that
/// is not in the set are ignored.
pub fn build_traffic_marked(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    spans: &mut BlockSpans,
    marks: &BlockMarks<'_>,
) -> Result<TrafficStats, DisplayError> {
    build_traffic_inner(l, proj, ell, set, st, Some(spans), *marks)
}

/// True when `entries` is strictly increasing by address, which is what every lookup needs.
fn sorted_by<T>(entries: &[T], address: impl Fn(&T) -> u32) -> bool {
    entries.len() <= MAX_TARGETS
        && entries.windows(2).all(|pair| {
            pair.first()
                .zip(pair.get(1))
                .is_none_or(|(left, right)| address(left) < address(right))
        })
}

/// The entry of `entries` for `addr`, which [`sorted_by`] holds sorted.
fn entry_of<T>(entries: &[T], addr: u32, address: impl Fn(&T) -> u32) -> Option<&T> {
    entries
        .binary_search_by_key(&addr, address)
        .ok()
        .and_then(|index| entries.get(index))
}

/// Checks every per-address list of `marks`.
fn marks_check(marks: &BlockMarks<'_>) -> Result<(), DisplayError> {
    let bad = |what: &'static str| Err(DisplayError::BadView(what));
    if !sorted_by(marks.alerts, |e| e.address) {
        return bad("alert marks are not strictly address-sorted");
    }
    if !sorted_by(marks.leaders, |e| e.address)
        || marks.leaders.iter().any(|l| l.len > MAX_LEADER_LEN)
    {
        return bad("leaders are not strictly address-sorted or too long");
    }
    if !sorted_by(marks.ownership, |e| e.address) {
        return bad("ownership entries are not strictly address-sorted");
    }
    if !sorted_by(marks.sources, |e| e.address) {
        return bad("source entries are not strictly address-sorted");
    }
    if !sorted_by(marks.assigned, |e| e.address) {
        return bad("assigned altitudes are not strictly address-sorted");
    }
    if !sorted_by(marks.destinations, |e| e.address) {
        return bad("destinations are not strictly address-sorted");
    }
    if !sorted_by(marks.pointouts, |e| e.address) {
        return bad("point-out marks are not strictly address-sorted");
    }
    if !sorted_by(marks.emergencies, |e| e.address)
        || marks
            .emergencies
            .iter()
            .any(|e| emergency_word(e.code, IDENT_OBSERVED).is_none())
    {
        return bad("emergencies are not strictly address-sorted or name no emergency code");
    }
    Ok(())
}

/// What the block of the target at `addr`, whose symbol is at `c`, is given by `marks`.
fn extras_for<'a>(
    marks: &BlockMarks<'a>,
    st: &TrafficStyle,
    addr: u32,
    c: (i32, i32),
) -> BlockExtras<'a> {
    let own = entry_of(marks.leaders, addr, |e| e.address);
    let owner = entry_of(marks.ownership, addr, |e| e.address).map(|e| e.owner);
    BlockExtras {
        alert: entry_of(marks.alerts, addr, |e| e.address),
        flash: marks.flash,
        assigned: entry_of(marks.assigned, addr, |e| e.address),
        owner,
        source: entry_of(marks.sources, addr, |e| e.address).map(|e| e.source),
        pointout: entry_of(marks.pointouts, addr, |e| e.address).is_some(),
        place: block_place(
            c,
            own.map_or(st.leader_dir, |l| l.dir),
            own.map_or(st.leader_len, |l| l.len),
            st.block_px,
        ),
        block_px: st.block_px,
        mark: st.unknown_mark && owner.is_none(),
        look: marks.look,
        destination: entry_of(marks.destinations, addr, |e| e.address).map(|e| e.text),
        claims: marks
            .policy
            .and_then(|p| entry_of(p, addr, |e| e.address))
            .map_or(0, |e| e.identity_claims),
    }
}

/// The history dots of target `i`, 2 px squares in the dim colour.
fn draw_trail(
    l: &mut DisplayList,
    proj: &Projection,
    set: &TargetSet,
    i: usize,
    trail_len: u8,
    st: &TrafficStyle,
    stats: &mut TrafficStats,
) -> Result<(), DisplayError> {
    let n = usize::from(trail_len).min(usize::from(st.trail_n));
    for k in 0..n {
        let at_k = i * MAX_TRAIL + k;
        let pos = set
            .trail_lat_e7
            .get(at_k)
            .zip(set.trail_lon_e7.get(at_k))
            .and_then(|(&tla, &tlo)| project(proj, tla, tlo));
        match pos {
            Some(p) => push_rect(
                l,
                add(p, -px(TRAIL_HALF), -px(TRAIL_HALF)),
                add(p, px(TRAIL_HALF), px(TRAIL_HALF)),
                palette::DIM_TEXT,
                LAYER_TRAIL,
            )?,
            None => stats.trail_dropped += 1,
        }
    }
    Ok(())
}

/// The symbols of `set`, each as the traffic build draws it, with a ring of `ring_radius_px` in
/// the alert colour round every target whose address is in `ringed` (strictly increasing), and
/// nothing else: no data block, tag, notice, leader, vector or trail. Returns the targets drawn.
///
/// Not an operational display; for images only. It draws no text, so it carries no alert text, no
/// banner and no notice a controller would need. Nothing on the operator path calls it.
pub fn build_symbols_not_operational_for_images(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    ringed: &[u32],
    ring_radius_px: i32,
) -> Result<TrafficStats, DisplayError> {
    style_check(st)?;
    let mut stats = TrafficStats::default();
    let screen = targets_screen(set, proj);
    for i in 0..set.lat_e7.len() {
        let Some(t) = scalars_at(set, i) else {
            stats.inconsistent += 1;
            continue;
        };
        let c = match target_map_position(screen, proj, i, t.lat, t.lon) {
            MapPos::On(c) => c,
            MapPos::Off => {
                stats.off_screen += 1;
                continue;
            }
            MapPos::Invalid => {
                stats.invalid_position += 1;
                continue;
            }
            MapPos::Unprojectable => {
                stats.unprojectable += 1;
                continue;
            }
        };
        let extras = BlockExtras {
            alert: None,
            flash: Flash::default(),
            assigned: None,
            owner: None,
            source: None,
            pointout: false,
            place: block_place(c, st.leader_dir, st.leader_len, st.block_px),
            block_px: st.block_px,
            mark: false,
            look: Look::Product,
            destination: None,
            claims: 0,
        };
        draw_target_markers(l, (proj, ell), c, t, st, &extras, &mut stats)?;
        if ringed.binary_search(&t.addr).is_ok() {
            push_circle(l, c, px(ring_radius_px), palette::ALERT, LAYER_SYMBOL)?;
        }
        stats.drawn += 1;
    }
    Ok(stats)
}

/// Draws the block in the look it is asked in; returns the text row of its tags, when it has one.
fn draw_block(
    l: &mut DisplayList,
    target: Scalars,
    (detail, reacquired, no_circle): (TrafficBlockDetail, bool, bool),
    extras: BlockExtras<'_>,
    stats: &mut TrafficStats,
) -> Result<Option<usize>, DisplayError> {
    if extras.look == Look::Eram {
        draw_eram_block(l, target, detail, reacquired, no_circle, extras, stats)
    } else {
        draw_data_block(l, target, detail, reacquired, no_circle, extras, stats)
    }
}

/// Keeps what writing `ISR` for target `index` will take, when it is marked; its block's first
/// text row is `first`.
fn note_isr(
    spans: Option<&mut BlockSpans>,
    index: usize,
    (tag_row, first): (Option<usize>, usize),
    extras: &BlockExtras<'_>,
) {
    let (Some(spans), true) = (spans, extras.claims & MARK_ISR != 0) else {
        return;
    };
    spans.isr.push(IsrMark {
        target: u32::try_from(index).unwrap_or(u32::MAX),
        tag_row: tag_row.and_then(|row| u8::try_from(row - first).ok()),
        anchor: extras.place.anchor,
        align: extras.place.align,
        size: extras.block_px,
        ink: extras.ink(),
    });
}

fn build_traffic_inner(
    l: &mut DisplayList,
    proj: &Projection,
    ell: &Ellipsoid,
    set: &TargetSet,
    st: &TrafficStyle,
    mut spans: Option<&mut BlockSpans>,
    marks: BlockMarks<'_>,
) -> Result<TrafficStats, DisplayError> {
    style_check(st)?;
    marks_check(&marks)?;
    if let Some(spans) = spans.as_deref_mut() {
        spans.first.clear();
        spans.rows.clear();
        spans.first.resize(set.lat_e7.len(), 0);
        spans.rows.resize(set.lat_e7.len(), 0);
        spans.leader.clear();
        spans.leader.resize(set.lat_e7.len(), NO_LEADER);
        spans.isr.clear();
        spans.isr_not_shown = 0;
    }
    let policy = marks.policy;
    let notice_px = marks.notice_px.unwrap_or(NOTICE_SIZE);
    validate_block_policy(set, policy)?;
    let mut stats = TrafficStats {
        refused: set.refused_full,
        malformed: set.refused_malformed,
        ..TrafficStats::default()
    };
    let mut tb = text_new();
    let screen = targets_screen(set, proj);
    for i in 0..set.lat_e7.len() {
        let Some(mut t) = scalars_at(set, i) else {
            stats.inconsistent += 1;
            continue;
        };
        let stated = marks
            .emergencies
            .binary_search_by_key(&t.addr, |e| e.address)
            .ok()
            .and_then(|at| marks.emergencies.get(at))
            .map(|e| e.code);
        if target_emergency_word(&t, stated).is_some() {
            stats.emergency_tracks = stats.emergency_tracks.saturating_add(1);
        }
        let duplicate = counts_toward_duplicate(t.ident, t.ident_state, t.ident_age_s)
            && set
                .code_count
                .get(usize::from(t.ident))
                .is_some_and(|&n| n >= 2);
        if duplicate {
            stats.duplicate_code_tracks = stats.duplicate_code_tracks.saturating_add(1);
        }
        let c = match target_map_position(screen, proj, i, t.lat, t.lon) {
            MapPos::On(c) => c,
            MapPos::Off => {
                stats.off_screen += 1;
                continue;
            }
            MapPos::Invalid => {
                stats.invalid_position += 1;
                continue;
            }
            MapPos::Unprojectable => {
                stats.unprojectable += 1;
                continue;
            }
        };
        let conflict = t.flags & T_CS_CONFLICT != 0;
        let extras = extras_for(&marks, st, t.addr, c);
        let ink = extras.ink();
        match extras.owner {
            Some(Ownership::Owned) => stats.owned_tracks += 1,
            Some(Ownership::NotOwned) => stats.not_owned_tracks += 1,
            None => stats.ownership_unknown_tracks += 1,
        }

        let reacq = t.reacq_age != NO_REACQ && t.reacq_age < st.reacquired_s;
        let at = LatLon::new(f64::from(t.lat) * 1e-7, f64::from(t.lon) * 1e-7).ok();

        draw_trail(l, proj, set, i, t.trail_len, st, &mut stats)?;

        // The velocity vector.
        match vector_end(proj, ell, at, t.track, t.gs, st.vector_min) {
            Vector::End(end) => {
                push_line(l, c, end, ink, LAYER_LEADER)?;
                stats.with_vector += 1;
            }
            Vector::BadTrack | Vector::Failed => stats.vector_lost += 1,
            Vector::Absent => {}
        }

        // The symbol and its markers (diamond, X, circle, reacquired ring) are drawn at every block
        // level. The doubt tags are drawn at every level too (`draw_data_block`).
        let no_circle = draw_target_markers(l, (proj, ell), c, t, st, &extras, &mut stats)?;

        let entry = policy.and_then(|entries| {
            entries
                .binary_search_by_key(&t.addr, |entry| entry.address)
                .ok()
                .and_then(|index| entries.get(index))
        });
        let mut detail = entry.map_or(TrafficBlockDetail::Full, |entry| entry.detail);
        if entry.is_some_and(|entry| entry.identity_claims & MARK_BLOCK_SUSPENDED != 0) {
            detail = TrafficBlockDetail::SymbolOnly;
        }
        if let Some(entry) = entry {
            t.flags = policy_flags(t.flags, entry);
            if let Some(callsign) = entry.flight_callsign {
                t.callsign = callsign;
            }
        }
        if duplicate {
            t.flags |= T_DUPLICATE_CODE;
        }
        let block_first = l.texts.x.len();
        let tag_row = draw_block(l, t, (detail, reacq, no_circle), extras, &mut stats)?;
        // The leader joins the symbol to a block that has text.
        if let (Some((from, to)), true) = (extras.place.line, l.texts.x.len() > block_first) {
            if let Some(slot) = spans.as_deref_mut().and_then(|s| s.leader.get_mut(i)) {
                *slot = u32::try_from(l.lines.x0.len()).unwrap_or(NO_LEADER);
            }
            push_line(l, from, to, ink, LAYER_LEADER)?;
            stats.leader_lines += 1;
        }
        if let Some(spans) = spans.as_deref_mut() {
            if let (Some(first), Some(rows)) = (spans.first.get_mut(i), spans.rows.get_mut(i)) {
                *first = u32::try_from(block_first).unwrap_or(u32::MAX);
                let drawn = u8::try_from(l.texts.x.len() - block_first).unwrap_or(u8::MAX);
                let alerted = extras.alerted();
                *rows = drawn.min(!SPAN_ALERT) | if alerted { SPAN_ALERT } else { 0 };
            }
        }
        note_isr(spans.as_deref_mut(), i, (tag_row, block_first), &extras);
        draw_emergency_word(l, c, &t, stated, extras.block_px)?;
        match detail {
            TrafficBlockDetail::Full => stats.full_blocks = stats.full_blocks.saturating_add(1),
            TrafficBlockDetail::AltitudeOnly => {
                stats.altitude_only_blocks = stats.altitude_only_blocks.saturating_add(1)
            }
            TrafficBlockDetail::SymbolOnly => {
                stats.symbol_only_targets = stats.symbol_only_targets.saturating_add(1)
            }
        }
        if conflict {
            stats.cs_conflict += 1;
        }
        stats.drawn += 1;
    }
    let h16 = i32::try_from(i64::from(proj.height) * 16).unwrap_or(i32::MAX);
    if set.refused_full > 0 {
        text_clear(&mut tb);
        text_push_str(&mut tb, NOT_DRAWN_HEAD);
        text_push_dec(&mut tb, u64::from(set.refused_full), 0);
        text_push_str(&mut tb, NOT_DRAWN_MID);
        text_push_dec(&mut tb, set.capacity as u64, 0);
        text_push_char(&mut tb, b')');
        notice(l, h16, 0, &tb, &mut stats, notice_px)?;
    }
    if set.refused_malformed > 0 {
        text_clear(&mut tb);
        text_push_str(&mut tb, "TARGETS MALFORMED - REPORT TO TECHNICIAN: ");
        text_push_dec(&mut tb, u64::from(set.refused_malformed), 0);
        text_push_str(&mut tb, " (REFUSED)");
        notice(l, h16, 1, &tb, &mut stats, notice_px)?;
    }
    Ok(stats)
}

/// The distance of notice row `row` (0 is the bottom one) from the frame bottom for notices drawn
/// at `size`: the distance and the row pitch both follow the size from today's 12 px.
pub(crate) fn notice_from_bottom(row: i32, size: u8) -> Result<i32, DisplayError> {
    let follow = |base: i32| {
        u32::try_from(base)
            .ok()
            .and_then(|b| crate::core::profile::follow_size(b, NOTICE_SIZE, size))
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(DisplayError::BadView(
                "traffic notice row position overflows",
            ))
    };
    Ok(follow(NOTICE_FROM_BOTTOM)?.saturating_add(row.saturating_mul(follow(NOTICE_PITCH)?)))
}

/// One notice line, `row` lines above the first, at the bottom left in the alert colour.
fn notice(
    l: &mut DisplayList,
    h16: i32,
    row: i32,
    tb: &TextBuf,
    stats: &mut TrafficStats,
    size: u8,
) -> Result<(), DisplayError> {
    if text_clipped(tb) {
        stats.text_clipped += 1;
    }
    let at_n = (
        px(NOTICE_X),
        h16.saturating_sub(px(notice_from_bottom(row, size)?)),
    );
    push_text(
        l,
        at_n,
        size,
        ALIGN_LEFT,
        palette::ALERT,
        LAYER_BLOCK,
        text_str(tb),
    )
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod symbols_image_tests {
    use super::*;
    use crate::core::palette::bytes_of;
    use crate::core::raster::{frame_len, rasterize, FrameSpec};

    const ORD: (i32, i32) = (419_786_000, -879_048_000);
    /// On the globe and without a place on the plane (see the antipode test in `tests/traffic.rs`).
    const UNPLACED: (i32, i32) = (-422_586_000, 918_952_000);
    const RING_PX: i32 = 14;

    fn target(lat: i32, lon: i32, addr: u32) -> Target {
        Target {
            lat_e7: lat,
            lon_e7: lon,
            track_ddeg: NO_U16,
            gs_dkt: NO_U16,
            alt_ft: NO_ALT,
            addr,
            ident: NO_IDENT,
            ident_age_s: u32::MAX,
            ident_state: IDENT_UNKNOWN,
            callsign: [0; 8],
            flags: 0,
            vrate_fpm: 0,
            reacq_age_s: NO_REACQ,
            meas_age_s: 0,
            r95_m: f32::NAN,
            trail: [(0, 0); MAX_TRAIL],
            trail_len: 0,
        }
    }

    /// Six targets: two drawn (the first ringed), one off the frame, one with no place on the
    /// plane, one whose position was spoilt after the push, one whose columns are short.
    fn set() -> TargetSet {
        let mut s = targets_new(8).unwrap();
        for t in [
            target(ORD.0, ORD.1, 0xA0_0001),
            target(ORD.0 + 500_000, ORD.1 + 500_000, 0xA0_0002),
            target(ORD.0 + 50_000_000, ORD.1, 0xA0_0003),
            target(UNPLACED.0, UNPLACED.1, 0xA0_0004),
            target(ORD.0, ORD.1, 0xA0_0005),
            target(ORD.0, ORD.1, 0xA0_0006),
        ] {
            targets_push(&mut s, &t).unwrap();
        }
        *s.lat_e7.get_mut(4).unwrap() = 900_000_001;
        s.addr.pop();
        s
    }

    fn draw(ringed: &[u32]) -> (DisplayList, TrafficStats, Projection) {
        let proj = crate::core::project::projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap();
        let mut l = crate::core::list::list_new(traffic_caps(8, &DEFAULT_STYLE).unwrap()).unwrap();
        let st = build_symbols_not_operational_for_images(
            &mut l,
            &proj,
            &oa_geo::wgs84(),
            &set(),
            &DEFAULT_STYLE,
            ringed,
            RING_PX,
        )
        .unwrap();
        (l, st, proj)
    }

    fn alert_pixels(l: &DisplayList, proj: &Projection) -> usize {
        let spec = FrameSpec {
            width: proj.width,
            height: proj.height,
            stride: proj.width * 4,
        };
        let mut buf = vec![0u8; frame_len(&spec)];
        rasterize(l, &spec, &mut buf).unwrap();
        let alert = bytes_of(crate::core::palette::ALERT).unwrap();
        buf.chunks_exact(4).filter(|p| **p == alert).count()
    }

    // REQ: OA-DSP-046
    #[test]
    fn the_symbol_only_build_counts_each_kind_of_target_exactly() {
        let (_, st, _) = draw(&[0xA0_0001]);
        assert_eq!(st.drawn, 2);
        assert_eq!(st.off_screen, 1);
        assert_eq!(st.unprojectable, 1);
        assert_eq!(st.invalid_position, 1);
        assert_eq!(st.inconsistent, 1);
        assert_eq!((st.refused, st.malformed), (0, 0));
        assert_eq!(st.alert_tags + st.leader_lines + st.text_clipped, 0);
    }

    // REQ: OA-DSP-046
    #[test]
    fn the_symbol_only_build_draws_a_ring_round_the_listed_target_and_no_text() {
        let (l, _, proj) = draw(&[0xA0_0001]);
        let (plain, _, _) = draw(&[]);
        assert_eq!(l.circles.x.len(), 1);
        assert_eq!(l.circles.colour, [crate::core::palette::ALERT]);
        assert_eq!(l.circles.r, [RING_PX * 16]);
        assert_eq!(plain.circles.x.len(), 0);
        assert!(l.texts.x.is_empty() && plain.texts.x.is_empty());
        // Two symbols are drawn in either case, so the lists differ only by the ring.
        assert_eq!(l.rects.x0.len(), plain.rects.x0.len());
        assert!(l.rects.x0.len() >= 2);
        // The ring's pixels are the alert colour, and nothing else in the picture is.
        assert!(alert_pixels(&l, &proj) >= 40);
        assert_eq!(alert_pixels(&plain, &proj), 0);
    }
}
