//! Controller track control, auto-acquisition areas and departure release on the session (shell,
//! row w4-34, OA-TRK-455 to 459, OA-FLT-086, OA-DIF-036, OA-REG-108). The design and the source of
//! each operation are in `docs/design/TRACK_CONTROL.md`.
//!
//! * The rule over every entry here: none of them, and no area file, stops a live aircraft's
//!   reports from being tracked, drawn, or seen by the nets that cover unassociated aircraft. Track
//!   control changes association, presentation and what the controller tracks, never
//!   surveillance. The tracker, the radar fusion and every report path are not changed, and
//!   nothing here refuses a report.
//! * The marks of an aircraft are three: dropped (its flight association is released, and the
//!   automatic address and code joins do not make it again until a start, or the plan changes),
//!   suspended (its data block is not drawn; the frame says so with a flag, JO 7110.65 5-14-8) and
//!   free (the scope shows the aircraft flight-less, a track kept without flight plan data,
//!   5-13-8 a). An aircraft with no flight is the aircraft with none of the nets reduced.
//! * An aircraft operation acts on the selected flight's aircraft. It is refused when another
//!   position owns the flight (the flight table's owner, as the handoff and altitude entries
//!   read it), when the owner is in doubt, and when the state forbids it.
//! * A coast track (5-13-8 b, c) is for a flight that is not in surveillance: an entry with the
//!   flight's callsign, the position of its last report and how long ago it was, and a speed.
//!   The position is propagated along the flight's resolved route and drawn as a coast with its
//!   basis. It is an estimate: it is not given to conflict alert or the terrain warning as
//!   surveillance. It ends when the aircraft is tracked.
//! * An auto-acquisition area file (`AREA id lat,lon lat,lon lat,lon ...`) decides only the
//!   automatic flight association: inside an area that is on, the address and code joins tag the
//!   target; outside, it is tracked and shown without a flight until the controller starts it.
//! * A departure release (4-3-4) is the controller's record of a release, a hold for release, a
//!   release time and a clearance void time, in a table of at most [`MAX_RELEASES`] flights. It
//!   starts nothing and no net reads it.
//! * Every command, taken or refused after the principal and time checks, is one `TRK-V1` record
//!   on the entry chain, appended before the table changes; a command whose record cannot be
//!   appended changes nothing. The command is replayed from the input log and reaches the same
//!   table. Every number here is our own choice; no FAA value is claimed.

use crate::alert_control::{AlertControlAudit, AUDIT_NOT_RECORDED, AUDIT_QUEUED};
use crate::entry_held::{Append, Landing, Pass, Record, Sink};
use crate::holds::clean;
use oa_audit_core::{Action, Event};
use oa_safety::geom::{polygon_contains, polygon_new, Polygon, Vertex};
use std::fmt::Write as _;

/// The most marks, aircraft whose track is dropped, suspended or free.
pub const MAX_MARKS: usize = 128;
/// The most start points held at once.
pub const MAX_START_POINTS: usize = 8;
/// The most auto-acquisition areas of a file, and the most vertices of one.
pub const MAX_AREAS: usize = 16;
pub const MAX_AREA_VERTICES: usize = 16;
/// The most departure releases held, and the most coast tracks.
pub const MAX_RELEASES: usize = 64;
pub const MAX_COASTS: usize = 16;
/// The most manual tags held, and the most tag points waiting.
pub const MAX_TAGS: usize = 128;
pub const MAX_TAG_POINTS: usize = 8;
/// The most bytes an area file may hold.
pub const MAX_FILE_BYTES: usize = 4096;
/// How long a start point waits for a report, and how near a report must be to it. Our own choice.
pub const START_POINT_LIFE_NS: i64 = 60_000_000_000;
pub const START_POINT_RADIUS_M: f64 = 3_704.0;
/// How far from its route the report point of a coast track may be (25 NM), the oldest the report
/// may be, and the fastest and slowest the speed. Our own choices.
pub const COAST_MAX_OFF_ROUTE_M: f64 = 46_300.0;
pub const COAST_MAX_AGE_S: u32 = 7_200;
pub const COAST_MAX_SPEED_KT: u32 = 700;
/// The most minutes a release time, a hold's delay or a void time may name (a day).
pub const MAX_RELEASE_MINUTES: u32 = 1_440;

const DROPPED: u8 = 1;
const SUSPENDED: u8 = 2;
const FREED: u8 = 4;

/// The refusals. Each is a row of `docs/operations/messages.toml`.
const NO_FLIGHT: &str =
    "track entry refused: the aircraft has no flight in the flight table; SELECT another aircraft";
const OWNED_BY_OTHER: &str =
    "track entry refused: another position owns the aircraft; the owner enters it, or hands the aircraft off first";
const OWNER_IN_DOUBT: &str =
    "track entry refused: the owner of the aircraft is in doubt; ask the controller who holds it";
const NO_TRACK: &str =
    "track entry refused: the aircraft has no live track; SELECT another aircraft";
const ALREADY_DROPPED: &str = "TRACK DROP refused: the aircraft is already dropped";
const ALREADY_SUSPENDED: &str = "TRACK SUSPEND refused: the data block is already suspended";
const ALREADY_FREED: &str = "TRACK FREE refused: the track is already free of its flight";
const NOTHING_TO_START: &str =
    "TRACK START refused: the aircraft is dropped, suspended or free of nothing; there is nothing to start";
const CARRIES_OTHER: &str =
    "TRACK START refused: the target already carries another flight; the other flight must be dropped first";
const MARKS_FULL: &str =
    "track entry refused: 128 aircraft already hold a track entry; enter TRACK START on one first";
const POINTS_FULL: &str =
    "TRACK START AT refused: 8 start points are waiting; wait for one to be taken or to expire";
const NO_AREA_FILE: &str =
    "ACQ refused: this run was given no auto-acquisition area file; start with --acquisition-file";
const NO_SUCH_AREA: &str = "ACQ refused: this run's area file has no area of that name";
const AREA_ALREADY: &str = "ACQ refused: the area is already in that state";
const LAST_AREA: &str =
    "ACQ refused: the last area on cannot be turned off; every aircraft outside one would show no flight";
const COAST_IN_SURVEILLANCE: &str =
    "TRACK COAST refused: the flight is in surveillance; a coast track is for a flight that is not (5-13-8)";
const COAST_NO_FLIGHT: &str =
    "TRACK COAST refused: no live flight has that callsign; check the callsign";
const COAST_AMBIGUOUS: &str =
    "TRACK COAST refused: more than one live flight has that callsign; coordinate which flight is meant";
const COAST_ALREADY: &str =
    "TRACK COAST refused: the flight already has a coast track; it ends when the aircraft is tracked";
const COAST_FULL: &str = "TRACK COAST refused: 16 coast tracks are held; wait for one to end";
const COAST_PLAN_STATE: &str =
    "TRACK COAST refused: the flight is not active; a coast track follows an active or departed flight";
pub const COAST_NO_PLAN: &str =
    "TRACK COAST refused: the flight has no plan at this centre; check the callsign";
pub const COAST_NO_ROUTE: &str =
    "TRACK COAST refused: the flight has no route in the route store; enter the route first";
pub const COAST_ROUTE_UNRESOLVED: &str =
    "TRACK COAST refused: the filed route did not resolve to a path; amend the route";
pub const COAST_ROUTE_BLOCKED: &str =
    "TRACK COAST refused: a refused amendment makes the route unavailable; send the route again";
pub const COAST_ROUTE_SHORT: &str =
    "TRACK COAST refused: the route has fewer than two points; amend the route";
pub const COAST_OFF_ROUTE: &str =
    "TRACK COAST refused: the report point is more than 25 NM from the route; check the point";
const NOT_WAITING: &str =
    "DEPARTURE refused: the flight is not waiting to depart; a release applies to a flight before it departs";
const ALREADY_RELEASED: &str = "DEPARTURE RELEASE refused: the flight is already released";
const ALREADY_HELD: &str = "DEPARTURE HOLD refused: the flight is already held for release";
const NOT_RELEASED: &str = "DEPARTURE refused: the flight has no release to change or withdraw";
const RELEASES_FULL: &str =
    "DEPARTURE refused: 64 flights hold a release; withdraw one or wait for a flight to depart";
const TAG_NO_FLIGHT: &str =
    "TRACK TAG refused: no live flight has that callsign; check the callsign";
const TAG_AMBIGUOUS: &str =
    "TRACK TAG refused: more than one live flight has that callsign; coordinate which flight is meant";
const TAG_NOT_ACTIVE: &str =
    "TRACK TAG refused: the flight is not active; a tag is for an active or departed flight";
const TAG_NO_TARGET: &str = "TRACK TAG refused: no live track has that key; check the key";
const TAG_CARRIES_OTHER: &str =
    "TRACK TAG refused: the target already carries another flight; drop it first";
const TAG_CARRIES_SAME: &str = "TRACK TAG refused: the target already carries that flight";
/// The key of the other track follows this text.
pub const TAG_ELSEWHERE: &str =
    "TRACK TAG refused: the flight is already associated with the live track of key";
const TAG_TABLE_FULL: &str =
    "TRACK TAG refused: 128 targets already carry a manual tag; drop or free one first";
const TAG_POINTS_FULL: &str =
    "TRACK TAG refused: 8 tag points are waiting; wait for one to be taken or to expire";
const NO_ACTOR: &str = "the position must be unit 1 or 2";

/// The refusals of the grammar and the value rules.
pub const TAG_USAGE: &str =
    "TRACK TAG takes a callsign and a target key in hex, or a callsign and AT lat,lon";
pub const TAG_KEY_TEXT: &str =
    "TRACK TAG key must be hex digits of an aircraft address or a radar handle";
pub const TRACK_USAGE: &str =
    "TRACK takes START, START AT lat,lon, DROP, SUSPEND, FREE, COAST callsign lat,lon age speed or TAG";
pub const DEPARTURE_USAGE: &str =
    "DEPARTURE takes RELEASE, WITHDRAW, HOLD, TIME minutes or VOID minutes";
pub const ACQ_USAGE: &str = "ACQ takes an area name and ON or OFF";
pub const ACQ_NAME_TEXT: &str = "ACQ area needs one to eight uppercase letters or digits";
pub const TRACK_POINT_TEXT: &str = "TRACK point must be lat,lon in decimal degrees";
pub const COAST_NAME_TEXT: &str =
    "TRACK COAST callsign needs one to eight uppercase letters or digits";
pub const COAST_VALUE_TEXT: &str =
    "TRACK COAST takes an age of 0 to 7200 seconds and a speed of 1 to 700 knots";
pub const MINUTES_TEXT: &str = "DEPARTURE minutes must be 1 to 1440";

/// What a track-control entry does.
// A7.2: cold enum, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackOp {
    /// Associate the selected flight with its target again: lift whatever holds it.
    Start,
    /// Tag the first target that reports near a point with the automatic association.
    StartAt { lat_e7: i32, lon_e7: i32 },
    /// End the controller's tracking: the target is unassociated.
    Drop,
    /// Do not draw the target's data block.
    Suspend,
    /// A track kept without flight plan data.
    Free,
    /// A flight-plan-aided coast track for a flight not in surveillance: the position of its last
    /// report, how many seconds ago it was made, and the speed to go along the route at.
    Coast {
        callsign: [u8; 8],
        lat_e7: i32,
        lon_e7: i32,
        age_s: u32,
        speed_kt: u32,
    },
    /// The selected, not yet departed, flight is released (4-3-4 a).
    Release,
    /// The release of the selected flight is withdrawn.
    Withdraw,
    /// Hold for release, with an expected delay in minutes (0 for none stated; 4-3-4 b).
    Hold { delay_min: u32 },
    /// A release time, in minutes from the entry (4-3-4 c).
    ReleaseTime { minutes: u32 },
    /// A clearance void time, in minutes from the entry (4-3-4 f).
    Void { minutes: u32 },
    /// The controller associates the named flight with the target of a key, whatever the joins
    /// say (JO 7110.65 5-14-4 c, 5-3-4 a): for a radar-only or Mode A-only aircraft the joins do
    /// not reach.
    Tag { callsign: [u8; 8], key: u32 },
    /// The same for the first target that reports within 2 NM of a point.
    TagAt {
        callsign: [u8; 8],
        lat_e7: i32,
        lon_e7: i32,
    },
    /// An auto-acquisition area is turned on or off.
    Area { id: [u8; 8], on: bool },
}

impl TrackOp {
    /// The word the console and the audit record use.
    pub fn word(&self) -> String {
        match self {
            TrackOp::Start => "START".into(),
            TrackOp::StartAt { lat_e7, lon_e7 } => format!("START-AT {lat_e7},{lon_e7}"),
            TrackOp::Drop => "DROP".into(),
            TrackOp::Suspend => "SUSPEND".into(),
            TrackOp::Free => "FREE".into(),
            TrackOp::Coast {
                callsign,
                lat_e7,
                lon_e7,
                age_s,
                speed_kt,
            } => format!(
                "COAST {} {lat_e7},{lon_e7} AGE {age_s} SPEED {speed_kt}",
                name_text(callsign)
            ),
            TrackOp::Tag { callsign, key } => format!("TAG {} {key:08X}", name_text(callsign)),
            TrackOp::TagAt {
                callsign,
                lat_e7,
                lon_e7,
            } => format!("TAG {} AT {lat_e7},{lon_e7}", name_text(callsign)),
            TrackOp::Release => "RELEASE".into(),
            TrackOp::Withdraw => "WITHDRAW".into(),
            TrackOp::Hold { delay_min } => format!("HOLD {delay_min}"),
            TrackOp::ReleaseTime { minutes } => format!("TIME {minutes}"),
            TrackOp::Void { minutes } => format!("VOID {minutes}"),
            TrackOp::Area { id, on } => {
                format!("AREA {} {}", name_text(id), if *on { "ON" } else { "OFF" })
            }
        }
    }

    /// Whether the entry acts on the selected aircraft or flight, so selection and ownership apply.
    pub const fn names_aircraft(&self) -> bool {
        !matches!(
            self,
            TrackOp::StartAt { .. }
                | TrackOp::Area { .. }
                | TrackOp::Coast { .. }
                | TrackOp::Tag { .. }
                | TrackOp::TagAt { .. }
        )
    }

    /// Whether the entry names its flight by callsign: the flight is the table's, not a selection.
    pub const fn names_by_callsign(&self) -> bool {
        matches!(
            self,
            TrackOp::Coast { .. } | TrackOp::Tag { .. } | TrackOp::TagAt { .. }
        )
    }

    /// The number the input log writes for the operation.
    pub const fn code(&self) -> u8 {
        match self {
            TrackOp::Start => 1,
            TrackOp::StartAt { .. } => 2,
            TrackOp::Drop => 3,
            TrackOp::Suspend => 4,
            TrackOp::Coast { .. } => 5,
            TrackOp::Free => 6,
            TrackOp::Release => 7,
            TrackOp::Withdraw => 8,
            TrackOp::Area { .. } => 9,
            TrackOp::Hold { .. } => 10,
            TrackOp::ReleaseTime { .. } => 11,
            TrackOp::Void { .. } => 12,
            TrackOp::Tag { .. } => 13,
            TrackOp::TagAt { .. } => 14,
        }
    }
}

/// The text of a name of up to eight bytes.
pub fn name_text(name: &[u8; 8]) -> String {
    name.iter()
        .take_while(|b| **b != 0)
        .map(|b| char::from(*b))
        .collect()
}

/// One entry with who made it and when. The aircraft and its flight are the selection's.
// A7.2: cold struct, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackCommand {
    /// The position the console acts for (unit 1 or 2).
    pub principal: u64,
    pub time_ns: i64,
    pub op: TrackOp,
    /// The selected aircraft, 0 for an entry that names none.
    pub address: u32,
    /// The selected flight's GUFI, 0 for an entry that names none.
    pub gufi: u128,
}

/// What the entry grammar reads: the operation.
// A7.2: cold struct, size guard waived; one per console row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackAction {
    pub op: TrackOp,
}

/// A command taken, and the audit record that holds it.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackReceipt {
    pub audit_sequence: u64,
    pub op: TrackOp,
    pub address: u32,
}

/// A command refused and why.
// A7.2: cold struct, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackRefusal {
    pub reason: String,
    /// Whether the refusal is on the entry chain.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> TrackRefusal {
    TrackRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// What the console says of a taken command. A drop says which position dropped the aircraft; it
/// is not a track loss.
pub fn receipt_line(unit: u32, receipt: &TrackReceipt) -> String {
    match receipt.op {
        TrackOp::Area { .. } | TrackOp::StartAt { .. } | TrackOp::TagAt { .. } => format!(
            "TRACK UNIT {unit} {} AUDIT {}",
            receipt.op.word(),
            receipt.audit_sequence
        ),
        TrackOp::Drop => format!(
            "TRACK DROPPED BY POSITION {unit} {:06X} AUDIT {}",
            receipt.address, receipt.audit_sequence
        ),
        _ => format!(
            "TRACK UNIT {unit} {} {:06X} AUDIT {}",
            receipt.op.word(),
            receipt.address,
            receipt.audit_sequence
        ),
    }
}

// ---- the value rules, called by the console grammar and by the entry request ----

/// A point of an entry: inside the globe, by the grammar's own range.
pub fn check_point(lat_e7: i32, lon_e7: i32) -> Result<(i32, i32), String> {
    if oa_display::console::point_in_range(lat_e7, lon_e7) {
        Ok((lat_e7, lon_e7))
    } else {
        Err(TRACK_POINT_TEXT.to_owned())
    }
}

/// An area name: one to eight capital letters or digits.
pub fn parse_area_id(text: &str) -> Result<[u8; 8], String> {
    crate::sectors::parse_name(text).map_err(|_| ACQ_NAME_TEXT.to_owned())
}

/// A callsign of a coast entry: one to eight capital letters or digits.
pub fn parse_callsign(text: &str) -> Result<[u8; 8], String> {
    crate::sectors::parse_name(text).map_err(|_| COAST_NAME_TEXT.to_owned())
}

/// The key of a target: the hex digits of an aircraft address (up to 24 bits) or of a radar
/// handle (from the radar key base up to 31 bits).
pub fn check_key(key: u32) -> Result<u32, String> {
    if (1..=0x00FF_FFFF).contains(&key)
        || (oa_track_core::RADAR_KEY_BASE..=0x7FFF_FFFF).contains(&key)
    {
        Ok(key)
    } else {
        Err(TAG_KEY_TEXT.to_owned())
    }
}

fn parse_key(text: &str) -> Result<u32, String> {
    if text.is_empty() || text.len() > 8 {
        return Err(TAG_KEY_TEXT.to_owned());
    }
    u32::from_str_radix(text, 16)
        .map_err(|_| TAG_KEY_TEXT.to_owned())
        .and_then(check_key)
}

/// The age and speed of a coast entry.
pub fn check_coast_values(age_s: u32, speed_kt: u32) -> Result<(u32, u32), String> {
    if age_s <= COAST_MAX_AGE_S && (1..=COAST_MAX_SPEED_KT).contains(&speed_kt) {
        Ok((age_s, speed_kt))
    } else {
        Err(COAST_VALUE_TEXT.to_owned())
    }
}

/// Minutes of a release time or a void time (1 to a day), or of a hold's delay (0 to a day).
pub fn check_minutes(minutes: u32, zero_ok: bool) -> Result<u32, String> {
    if (u32::from(!zero_ok)..=MAX_RELEASE_MINUTES).contains(&minutes) {
        Ok(minutes)
    } else {
        Err(MINUTES_TEXT.to_owned())
    }
}

/// The state a code names: 0 on, 1 off.
pub fn area_state_from_code(code: u8) -> Result<bool, String> {
    match code {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(ACQ_USAGE.to_owned()),
    }
}

/// Reads `TRACK ...`, `DEPARTURE ...` and `ACQ ...`; `None` when the first word is none of them.
pub fn parse_track(fields: &[&str]) -> Option<Result<TrackAction, String>> {
    let op = match fields {
        ["TRACK", rest @ ..] => parse_track_word(rest),
        ["DEPARTURE", rest @ ..] => parse_departure_word(rest),
        ["ACQ", id, state @ ("ON" | "OFF")] => parse_area_id(id).and_then(|id| {
            Ok(TrackOp::Area {
                id,
                on: area_state_from_code(u8::from(*state == "OFF"))?,
            })
        }),
        ["ACQ", ..] => Err(ACQ_USAGE.to_owned()),
        _ => return None,
    };
    Some(op.map(|op| TrackAction { op }))
}

fn parse_point(text: &str) -> Result<(i32, i32), String> {
    let bad = || TRACK_POINT_TEXT.to_owned();
    let (lat, lon) = text.split_once(',').ok_or_else(bad)?;
    let lat_e7 = oa_display::console::parse_degrees_e7(lat, 214).ok_or_else(bad)?;
    let lon_e7 = oa_display::console::parse_degrees_e7(lon, 214).ok_or_else(bad)?;
    check_point(lat_e7, lon_e7)
}

fn parse_track_word(rest: &[&str]) -> Result<TrackOp, String> {
    match rest {
        ["START"] => Ok(TrackOp::Start),
        ["START", "AT", point] => {
            parse_point(point).map(|(lat_e7, lon_e7)| TrackOp::StartAt { lat_e7, lon_e7 })
        }
        ["DROP"] => Ok(TrackOp::Drop),
        ["SUSPEND"] => Ok(TrackOp::Suspend),
        ["FREE"] => Ok(TrackOp::Free),
        ["TAG", callsign, "AT", point] => {
            let callsign = parse_callsign(callsign)?;
            let (lat_e7, lon_e7) = parse_point(point)?;
            Ok(TrackOp::TagAt {
                callsign,
                lat_e7,
                lon_e7,
            })
        }
        ["TAG", callsign, key] => Ok(TrackOp::Tag {
            callsign: parse_callsign(callsign)?,
            key: parse_key(key)?,
        }),
        ["TAG", ..] => Err(TAG_USAGE.to_owned()),
        ["COAST", callsign, point, age, speed] => {
            let callsign = parse_callsign(callsign)?;
            let (lat_e7, lon_e7) = parse_point(point)?;
            let number = |text: &str| text.parse::<u32>().map_err(|_| COAST_VALUE_TEXT.to_owned());
            let (age_s, speed_kt) = check_coast_values(number(age)?, number(speed)?)?;
            Ok(TrackOp::Coast {
                callsign,
                lat_e7,
                lon_e7,
                age_s,
                speed_kt,
            })
        }
        _ => Err(TRACK_USAGE.to_owned()),
    }
}

fn parse_departure_word(rest: &[&str]) -> Result<TrackOp, String> {
    let minutes = |text: &str, zero_ok: bool| {
        text.parse::<u32>()
            .map_err(|_| MINUTES_TEXT.to_owned())
            .and_then(|n| check_minutes(n, zero_ok))
    };
    match rest {
        ["RELEASE"] => Ok(TrackOp::Release),
        ["WITHDRAW"] => Ok(TrackOp::Withdraw),
        ["HOLD"] => Ok(TrackOp::Hold { delay_min: 0 }),
        ["HOLD", n] => Ok(TrackOp::Hold {
            delay_min: minutes(n, true)?,
        }),
        ["TIME", n] => Ok(TrackOp::ReleaseTime {
            minutes: minutes(n, false)?,
        }),
        ["VOID", n] => Ok(TrackOp::Void {
            minutes: minutes(n, false)?,
        }),
        _ => Err(DEPARTURE_USAGE.to_owned()),
    }
}

// ---- the adapted areas ----

/// The areas of a file, read and checked.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Debug, PartialEq)]
pub struct AcqData {
    sha256: [u8; 32],
    areas: Vec<([u8; 8], Polygon)>,
}

/// A handle on a file's areas. The data is leaked once per run so the handle is plain `Copy` data
/// in the session options, as the other configs are.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug)]
pub struct AcqConfig {
    data: &'static AcqData,
}

impl PartialEq for AcqConfig {
    fn eq(&self, other: &Self) -> bool {
        self.data.sha256 == other.data.sha256
    }
}
impl Eq for AcqConfig {}

impl AcqConfig {
    pub fn sha256(&self) -> [u8; 32] {
        self.data.sha256
    }

    /// The names of the areas, in file order.
    pub fn names(&self) -> Vec<[u8; 8]> {
        self.data.areas.iter().map(|(id, _)| *id).collect()
    }
}

/// The line the run's settings carry for the file; none without one.
pub fn settings_text(config: Option<&AcqConfig>) -> String {
    config.map_or_else(String::new, |c| {
        format!(
            "acquisition_file_sha256\t{}\n",
            oa_sha256::to_hex(&c.sha256())
        )
    })
}

fn read_vertex(text: &str) -> Option<Vertex> {
    let (lat, lon) = text.split_once(',')?;
    let lat_e7 = oa_display::console::parse_degrees_e7(lat, 214)?;
    let lon_e7 = oa_display::console::parse_degrees_e7(lon, 214)?;
    oa_display::console::point_in_range(lat_e7, lon_e7).then_some((lat_e7, lon_e7))
}

/// Checks the file's bytes: bounded, text, and at least one area, each of a name once, three to
/// [`MAX_AREA_VERTICES`] vertices and a polygon the inhibition polygon rules accept (no crossing
/// edges, no repeated vertex, no edge over 180 degrees of longitude). A line is `AREA name
/// lat,lon lat,lon ...`; `#` starts a comment. A malformed file is refused whole, naming its line.
pub fn parse_file(bytes: &[u8]) -> Result<AcqConfig, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "auto-acquisition file is {} bytes, over the {MAX_FILE_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "auto-acquisition file line {} is not UTF-8; correct the file and start again",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    let mut areas: Vec<([u8; 8], Polygon)> = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let fail = |why: &str| {
            format!(
                "auto-acquisition file line {}: {why}; correct the file and start again",
                at + 1
            )
        };
        let mut words = line.split_ascii_whitespace();
        if words.next() != Some("AREA") {
            return Err(fail("a line is AREA name lat,lon lat,lon lat,lon ..."));
        }
        let id = words
            .next()
            .ok_or_else(|| fail("AREA has no name"))
            .and_then(|w| parse_area_id(w).map_err(|e| fail(&e)))?;
        if areas.iter().any(|(known, _)| *known == id) {
            return Err(fail("the area name is repeated; give each area once"));
        }
        let mut vertices: Vec<Vertex> = Vec::new();
        for word in words {
            let vertex = read_vertex(word)
                .ok_or_else(|| fail("a vertex is not lat,lon in decimal degrees"))?;
            if vertices.len() >= MAX_AREA_VERTICES {
                return Err(fail("an area has at most 16 vertices"));
            }
            vertices.push(vertex);
        }
        if vertices.len() < 3 {
            return Err(fail("an area needs at least 3 vertices"));
        }
        let polygon = polygon_new(&vertices).map_err(fail)?;
        if areas.len() >= MAX_AREAS {
            return Err(fail("a file has at most 16 areas"));
        }
        areas.push((id, polygon));
    }
    if areas.is_empty() {
        return Err(
            "auto-acquisition file holds no area; put at least one AREA line in it".to_owned(),
        );
    }
    Ok(AcqConfig {
        data: Box::leak(Box::new(AcqData {
            sha256: oa_sha256::sha256(bytes),
            areas,
        })),
    })
}

// ---- the state ----

/// One aircraft's track entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mark {
    address: u32,
    bits: u8,
    /// The flight the aircraft was dropped or freed from, so a start can name it.
    gufi: u128,
    /// The address and code the flight's plan stated at the drop: the drop holds until they change.
    plan_address: u32,
    plan_code: u16,
}

/// A controller's association of a flight with a target (OA-TRK-455).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ManualTag {
    key: u32,
    gufi: u128,
}

/// A tag waiting for the first target that reports near a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TagPoint {
    gufi: u128,
    lat_e7: i32,
    lon_e7: i32,
    until_ns: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StartPoint {
    lat_e7: i32,
    lon_e7: i32,
    until_ns: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    id: [u8; 8],
    poly: Polygon,
    on: bool,
}

/// A coast track for a flight not in surveillance.
// A7.2: cold struct, size guard waived; at most `MAX_COASTS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoastTrack {
    pub gufi: u128,
    /// The aircraft address the plan states, 0 when none.
    pub address: u32,
    pub callsign: [u8; 8],
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// The time of the report the position is of.
    pub report_ns: i64,
    pub speed_kt: u32,
    pub unit: u8,
}

/// Where a coast track is now, along its route, and what the position rests on.
// A7.2: cold struct, size guard waived; at most `MAX_COASTS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoastPoint {
    pub callsign: [u8; 8],
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub age_s: u32,
    pub speed_kt: u32,
    /// The route ended before the distance the speed gives: the point is the route's last.
    pub at_route_end: bool,
}

/// Where a departure release stands.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseState {
    Released,
    HoldForRelease,
    Withdrawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Release {
    pub gufi: u128,
    pub address: u32,
    pub unit: u8,
    pub time_ns: i64,
    pub state: ReleaseState,
    /// The expected delay a hold for release stated, in minutes; 0 for none.
    pub delay_min: u32,
    /// The earliest time the flight may depart, 0 for none (a release time).
    pub release_at_ns: i64,
    /// The time the clearance is void if the flight is not off, 0 for none.
    pub void_at_ns: i64,
}

/// What a release says at a time (4-3-4).
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseStatus {
    None,
    Withdrawn,
    Hold,
    /// Released for departure at a time not yet come.
    WaitingTime,
    Released,
    /// The void time passed: the pilot's authority to depart is withdrawn until a new release.
    Void,
}

/// What the table has done, ever.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlCounts {
    /// Targets tagged by the automatic association inside an area that is on.
    pub acquired_by_area: u64,
    /// Targets tagged at a start point.
    pub started_at_point: u64,
    /// Targets the acquisition table had no room for: shown without a flight.
    pub acquired_full: u64,
    /// Coast tracks handed over to surveillance.
    pub coast_handed_over: u64,
    /// Frames in which an automatic join named another flight for a manually tagged target: the
    /// join was refused and the controller's tag kept.
    pub tag_joins_refused: u64,
    /// Targets a tag point bound.
    pub tagged_at_point: u64,
}

/// The facts of the session an entry is checked against.
// A7.2: cold struct, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The aircraft has a live track.
    pub live: bool,
    /// The selected flight (for a coast entry, the flight the callsign names), when the table
    /// holds it.
    pub flight: Option<FlightFacts>,
    /// The name of the position the entry is made for.
    pub actor: [u8; 8],
    /// Another flight is joined to the aircraft's address by a live plan.
    pub carries_other: bool,
    /// How many live flights the callsign of a coast entry names.
    pub callsign_matches: usize,
    /// Why the route of a coast entry cannot be used, when it cannot.
    pub route_problem: Option<&'static str>,
    /// What a tag entry is checked against.
    pub tag: TagFacts,
}

/// What the session says of the target and the flight of a tag entry.
// A7.2: cold struct, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TagFacts {
    /// The flight the joins or a manual tag put on the target is another flight.
    pub target_other: bool,
    /// The flight the joins or a manual tag put on the target is the named flight.
    pub target_same: bool,
    /// The key of another live track the named flight is associated with, when it is.
    pub elsewhere: Option<u32>,
}

/// What the flight table says of a flight.
// A7.2: cold struct, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightFacts {
    pub owner: [u8; 8],
    pub owner_in_doubt: bool,
    /// This centre's plan state (`oa_flight::ST_*`).
    pub plan_state: u8,
    /// The address and the assigned code the plan states, 0 for none.
    pub address: u32,
    pub code: u16,
}

/// The track entries of a session.
// A7.2: cold struct, size guard waived; one per session.
#[derive(Clone, Debug, Default)]
pub struct TrackControl {
    marks: Vec<Mark>,
    points: Vec<StartPoint>,
    tags: Vec<ManualTag>,
    tag_points: Vec<TagPoint>,
    areas: Vec<Area>,
    releases: Vec<Release>,
    coasts: Vec<CoastTrack>,
    coast_points: Vec<CoastPoint>,
    /// The addresses tagged by the automatic association, sorted; only with areas.
    acquired: std::sync::Arc<Vec<u32>>,
    acquired_capacity: usize,
    counts: ControlCounts,
    areas_sha256: Option<[u8; 32]>,
}

impl TrackControl {
    /// The digest of the area file the table was given, `None` with none.
    pub fn areas_sha256(&self) -> Option<[u8; 32]> {
        self.areas_sha256
    }

    /// Whether nothing here can change which flight an aircraft shows.
    pub fn idle(&self) -> bool {
        self.marks.is_empty()
            && self.areas.is_empty()
            && self.tags.is_empty()
            && self.tag_points.is_empty()
    }

    /// Whether the table holds what a new one holds: no entry, release, coast or area, and nothing
    /// counted.
    pub(crate) fn is_untouched(&self) -> bool {
        self.idle()
            && self.points.is_empty()
            && self.releases.is_empty()
            && self.coasts.is_empty()
            && self.coast_points.is_empty()
            && self.areas_sha256.is_none()
            && self.counts == ControlCounts::default()
    }

    /// Loads the areas of a file, all on, with room to tag `capacity` aircraft. Once.
    pub fn install_areas(&mut self, config: &AcqConfig, capacity: usize) -> Result<(), String> {
        if !self.areas.is_empty() {
            return Err("auto-acquisition areas are already set".into());
        }
        self.areas_sha256 = Some(config.sha256());
        self.acquired_capacity = capacity;
        std::sync::Arc::make_mut(&mut self.acquired).reserve_exact(capacity);
        self.areas = config
            .data
            .areas
            .iter()
            .map(|(id, poly)| Area {
                id: *id,
                poly: *poly,
                on: true,
            })
            .collect();
        Ok(())
    }

    pub fn counts(&self) -> ControlCounts {
        self.counts
    }

    /// The areas by name and whether each is on.
    pub fn area_states(&self) -> Vec<([u8; 8], bool)> {
        self.areas.iter().map(|a| (a.id, a.on)).collect()
    }

    fn find(&self, address: u32) -> Result<usize, usize> {
        self.marks.binary_search_by_key(&address, |m| m.address)
    }

    fn bits(&self, address: u32) -> u8 {
        self.find(address)
            .ok()
            .and_then(|at| self.marks.get(at))
            .map_or(0, |m| m.bits)
    }

    /// Whether any area is on, so the association waits for the aircraft to be tagged.
    pub fn gating(&self) -> bool {
        self.areas.iter().any(|a| a.on)
    }

    /// Whether the automatic association tags the aircraft: with no area file it always does.
    fn tagged(&self, address: u32) -> bool {
        !self.gating() || self.acquired.binary_search(&address).is_ok() || self.has_tag(address)
    }

    /// The flight the controller tagged the target with, when one.
    pub fn tag_of(&self, key: u32) -> Option<u128> {
        let at = self.tags.binary_search_by_key(&key, |t| t.key).ok()?;
        self.tags.get(at).map(|t| t.gufi)
    }

    /// Each target the controller tagged, with its flight.
    pub(crate) fn tag_pairs(&self) -> impl Iterator<Item = (u32, u128)> + '_ {
        self.tags.iter().map(|t| (t.key, t.gufi))
    }

    /// Whether the controller tagged the target.
    pub fn has_tag(&self, key: u32) -> bool {
        !self.tags.is_empty() && self.tag_of(key).is_some()
    }

    /// The target the flight is manually tagged to, when one.
    pub fn tag_key_of_flight(&self, gufi: u128) -> Option<u32> {
        self.tags.iter().find(|t| t.gufi == gufi).map(|t| t.key)
    }

    /// Whether `note_position` has anything to do for the target.
    pub fn wants_position(&self, key: u32) -> bool {
        (!self.tag_points.is_empty() && !self.has_tag(key))
            || (self.gating() && !self.is_tagged(key))
    }

    /// Counts the automatic join of a tagged target that names another flight: refused.
    pub fn note_join_refused(&mut self) {
        self.counts.tag_joins_refused = self.counts.tag_joins_refused.saturating_add(1);
    }

    /// The tags, by key, with their flights.
    pub fn tags(&self) -> impl Iterator<Item = (u32, u128)> + '_ {
        self.tags.iter().map(|t| (t.key, t.gufi))
    }

    fn put_tag(&mut self, key: u32, gufi: u128) {
        if self.tags.capacity() == 0 {
            self.tags.reserve_exact(MAX_TAGS);
        }
        match self.tags.binary_search_by_key(&key, |t| t.key) {
            Ok(at) => {
                if let Some(t) = self.tags.get_mut(at) {
                    t.gufi = gufi;
                }
            }
            Err(at) => self.tags.insert(at, ManualTag { key, gufi }),
        }
    }

    fn remove_tag(&mut self, key: u32) {
        if let Ok(at) = self.tags.binary_search_by_key(&key, |t| t.key) {
            self.tags.remove(at);
        }
    }

    /// Whether the aircraft shows no flight and the joins make none: it was dropped, or an area
    /// file is loaded and the aircraft is not tagged. It is tracked, drawn and on the nets
    /// all the same. Read for each track of a frame, so it is one test when nothing is set.
    pub fn unassociated(&self, address: u32) -> bool {
        !self.idle() && (self.bits(address) & DROPPED != 0 || !self.tagged(address))
    }

    /// Whether the scope shows the aircraft's track without its flight: a free track.
    pub fn is_freed(&self, address: u32) -> bool {
        !self.marks.is_empty() && self.bits(address) & FREED != 0
    }

    /// Whether the aircraft's data block is suspended (JO 7110.65 5-14-8): presentation only.
    pub fn is_suspended(&self, address: u32) -> bool {
        !self.marks.is_empty() && self.bits(address) & SUSPENDED != 0
    }

    /// The aircraft dropped, with the flight each was dropped from, ascending: the selection keeps
    /// naming the flight so a start can name it.
    pub fn dropped(&self) -> impl Iterator<Item = (u32, u128)> + '_ {
        self.marks
            .iter()
            .filter(|m| m.bits & DROPPED != 0)
            .map(|m| (m.address, m.gufi))
    }

    /// The addresses of the aircraft shown without a flight by a free or a drop, ascending.
    pub fn flightless(&self) -> impl Iterator<Item = u32> + '_ {
        self.marks
            .iter()
            .filter(|m| m.bits & (DROPPED | FREED) != 0)
            .map(|m| m.address)
    }

    /// The mark the block policy carries for the aircraft: the display's suspended-block bit, or 0.
    pub fn block_mark(&self, address: u32) -> u8 {
        if self.is_suspended(address) {
            oa_display::core::traffic::MARK_BLOCK_SUSPENDED
        } else {
            0
        }
    }

    /// The addresses of the aircraft with a suspended block, ascending.
    pub fn suspended(&self) -> impl Iterator<Item = u32> + '_ {
        self.marks
            .iter()
            .filter(|m| m.bits & SUSPENDED != 0)
            .map(|m| m.address)
    }

    fn set_mark(&mut self, address: u32, set: u8, clear: u8, gufi: u128, plan: (u32, u16)) {
        match self.find(address) {
            Ok(at) => {
                if let Some(mark) = self.marks.get_mut(at) {
                    mark.bits = (mark.bits & !clear) | set;
                    if set & DROPPED != 0 {
                        mark.gufi = gufi;
                        (mark.plan_address, mark.plan_code) = plan;
                    }
                    if mark.bits == 0 {
                        self.marks.remove(at);
                    }
                }
            }
            Err(at) if set != 0 => {
                if self.marks.capacity() == 0 {
                    self.marks.reserve_exact(MAX_MARKS);
                }
                self.marks.insert(
                    at,
                    Mark {
                        address,
                        bits: set,
                        gufi,
                        plan_address: plan.0,
                        plan_code: plan.1,
                    },
                );
            }
            Err(_) => {}
        }
    }

    /// Ends the marks that no longer hold. `live` says whether the aircraft has a track,
    /// `plan` what the plan of a flight states now (its address and code), `None` when the flight
    /// is gone. A mark ends with its track; a drop ends too when its plan changes, so the joins
    /// may tag the aircraft again.
    pub fn refresh(
        &mut self,
        live: impl Fn(u32) -> bool,
        plan: impl Fn(u128) -> Option<(u32, u16)>,
        active: impl Fn(u128) -> bool,
    ) {
        self.tags.retain(|t| live(t.key) && active(t.gufi));
        let mut at = 0;
        while let Some(mark) = self.marks.get_mut(at) {
            let keep = live(mark.address);
            if !keep {
                self.marks.remove(at);
                continue;
            }
            if mark.bits & DROPPED != 0
                && plan(mark.gufi) != Some((mark.plan_address, mark.plan_code))
            {
                mark.bits &= !DROPPED;
            }
            if mark.bits == 0 {
                self.marks.remove(at);
            } else {
                at += 1;
            }
        }
        if !self.areas.is_empty() && !self.acquired.is_empty() {
            std::sync::Arc::make_mut(&mut self.acquired).retain(|a| live(*a));
        }
    }

    /// Tags the aircraft when it is inside an area that is on, or near a start point. Called for
    /// each live aircraft not yet tagged, with its position.
    pub fn note_position(&mut self, address: u32, (lat_e7, lon_e7): (i32, i32), now_ns: i64) {
        if !self.tag_points.is_empty() && !self.has_tag(address) {
            self.tag_points.retain(|p| now_ns < p.until_ns);
            let near = self
                .tag_points
                .iter()
                .position(|p| within(p.lat_e7, p.lon_e7, lat_e7, lon_e7));
            if let Some(at) = near {
                if self.tags.len() < MAX_TAGS && self.bits(address) & DROPPED == 0 {
                    let point = self.tag_points.remove(at);
                    self.put_tag(address, point.gufi);
                    self.counts.tagged_at_point = self.counts.tagged_at_point.saturating_add(1);
                    return;
                }
            }
        }
        if !self.gating() || self.acquired.binary_search(&address).is_ok() {
            return;
        }
        self.points.retain(|p| now_ns < p.until_ns);
        let inside = self
            .areas
            .iter()
            .any(|a| a.on && polygon_contains(&a.poly, lat_e7, lon_e7));
        let near = self
            .points
            .iter()
            .position(|p| within(p.lat_e7, p.lon_e7, lat_e7, lon_e7));
        if !inside && near.is_none() {
            return;
        }
        let Err(at) = self.acquired.binary_search(&address) else {
            return;
        };
        if self.acquired.len() >= self.acquired_capacity {
            self.counts.acquired_full = self.counts.acquired_full.saturating_add(1);
            return;
        }
        std::sync::Arc::make_mut(&mut self.acquired).insert(at, address);
        match near {
            Some(p) if !inside => {
                self.points.remove(p);
                self.counts.started_at_point = self.counts.started_at_point.saturating_add(1);
            }
            _ => {
                self.counts.acquired_by_area = self.counts.acquired_by_area.saturating_add(1);
            }
        }
    }

    /// Whether the aircraft is tagged by the automatic association (tests and readers).
    pub fn is_tagged(&self, address: u32) -> bool {
        self.tagged(address)
    }

    /// The coast tracks, oldest first.
    pub fn coasts(&self) -> &[CoastTrack] {
        &self.coasts
    }

    /// Ends the coast tracks whose flight is gone or inactive, or whose aircraft is tracked now
    /// (`tracked` is asked with the plan's address), the last handed over to surveillance.
    pub fn refresh_coasts(
        &mut self,
        tracked: impl Fn(u32) -> bool,
        waiting: impl Fn(u128) -> bool,
    ) {
        let mut handed = 0u64;
        self.coasts.retain(|c| {
            if c.address != 0 && tracked(c.address) {
                handed += 1;
                return false;
            }
            waiting(c.gufi)
        });
        self.counts.coast_handed_over = self.counts.coast_handed_over.saturating_add(handed);
    }

    /// Replaces the positions the frame draws for the coast tracks.
    pub fn set_coast_points(&mut self, points: impl Iterator<Item = CoastPoint>) {
        self.coast_points.clear();
        self.coast_points.extend(points);
    }

    /// Where each coast track is at the frame, along its route.
    pub fn coast_points(&self) -> &[CoastPoint] {
        &self.coast_points
    }

    /// The departure release of a flight, when there is one.
    pub fn release_of(&self, gufi: u128) -> Option<Release> {
        self.releases.iter().find(|r| r.gufi == gufi).copied()
    }

    /// What the flight's release says at `now_ns`.
    pub fn release_status(&self, gufi: u128, now_ns: i64) -> ReleaseStatus {
        let Some(r) = self.release_of(gufi) else {
            return ReleaseStatus::None;
        };
        match r.state {
            ReleaseState::Withdrawn => ReleaseStatus::Withdrawn,
            ReleaseState::HoldForRelease => ReleaseStatus::Hold,
            ReleaseState::Released if r.void_at_ns != 0 && now_ns >= r.void_at_ns => {
                ReleaseStatus::Void
            }
            ReleaseState::Released if r.release_at_ns > now_ns => ReleaseStatus::WaitingTime,
            ReleaseState::Released => ReleaseStatus::Released,
        }
    }

    /// Every release held, oldest first.
    pub fn releases(&self) -> &[Release] {
        &self.releases
    }

    /// Forgets the releases of flights `waiting` says no longer wait to depart.
    pub fn prune_releases(&mut self, waiting: impl Fn(u128) -> bool) {
        self.releases.retain(|r| waiting(r.gufi));
    }

    /// Checks an entry against the table and `facts`; the reason it is refused, or `Ok`. Changes
    /// nothing.
    pub fn decide(&self, command: &TrackCommand, facts: &Facts) -> Result<(), &'static str> {
        let op = command.op;
        if op.names_aircraft() || op.names_by_callsign() {
            let flight = match (facts.flight, op) {
                (Some(f), _) => f,
                (None, TrackOp::Coast { .. }) if facts.callsign_matches > 1 => {
                    return Err(COAST_AMBIGUOUS)
                }
                (None, TrackOp::Coast { .. }) => return Err(COAST_NO_FLIGHT),
                (None, TrackOp::Tag { .. } | TrackOp::TagAt { .. })
                    if facts.callsign_matches > 1 =>
                {
                    return Err(TAG_AMBIGUOUS)
                }
                (None, TrackOp::Tag { .. } | TrackOp::TagAt { .. }) => return Err(TAG_NO_FLIGHT),
                (None, _) => return Err(NO_FLIGHT),
            };
            if flight.owner_in_doubt {
                return Err(OWNER_IN_DOUBT);
            }
            if flight.owner != [0; 8] && flight.owner != facts.actor {
                return Err(OWNED_BY_OTHER);
            }
        }
        let bits = self.bits(command.address);
        let marks_room = self.marks.len() < MAX_MARKS || self.find(command.address).is_ok();
        match op {
            TrackOp::Start => {
                if bits == 0 {
                    return Err(NOTHING_TO_START);
                }
                if !facts.live {
                    return Err(NO_TRACK);
                }
                if bits & DROPPED != 0 && facts.carries_other {
                    return Err(CARRIES_OTHER);
                }
            }
            TrackOp::StartAt { .. } => {
                if self.points.len() >= MAX_START_POINTS {
                    return Err(POINTS_FULL);
                }
            }
            TrackOp::Drop => {
                if bits & DROPPED != 0 {
                    return Err(ALREADY_DROPPED);
                }
                if !facts.live {
                    return Err(NO_TRACK);
                }
                if !marks_room {
                    return Err(MARKS_FULL);
                }
            }
            TrackOp::Suspend => {
                if bits & SUSPENDED != 0 {
                    return Err(ALREADY_SUSPENDED);
                }
                if !facts.live {
                    return Err(NO_TRACK);
                }
                if !marks_room {
                    return Err(MARKS_FULL);
                }
            }
            TrackOp::Free => {
                if bits & FREED != 0 {
                    return Err(ALREADY_FREED);
                }
                if !facts.live {
                    return Err(NO_TRACK);
                }
                if !marks_room {
                    return Err(MARKS_FULL);
                }
            }
            TrackOp::Coast { .. } => self.decide_coast(command.gufi, facts)?,
            TrackOp::Tag { .. } | TrackOp::TagAt { .. } => self.decide_tag(command, facts)?,
            TrackOp::Release
            | TrackOp::Withdraw
            | TrackOp::Hold { .. }
            | TrackOp::ReleaseTime { .. }
            | TrackOp::Void { .. } => self.decide_release(command, facts)?,
            TrackOp::Area { id, on } => self.decide_area(&id, on)?,
        }
        Ok(())
    }

    fn decide_tag(&self, command: &TrackCommand, facts: &Facts) -> Result<(), &'static str> {
        let flight = facts.flight.ok_or(TAG_NO_FLIGHT)?;
        if !matches!(
            flight.plan_state,
            oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
        ) {
            return Err(TAG_NOT_ACTIVE);
        }
        if facts.tag.elsewhere.is_some()
            || self.tag_key_of_flight(command.gufi).is_some_and(|key| {
                !matches!(command.op, TrackOp::Tag { .. }) || key != command.address
            })
        {
            return Err(TAG_ELSEWHERE);
        }
        match command.op {
            TrackOp::Tag { .. } => {
                if !facts.live {
                    return Err(TAG_NO_TARGET);
                }
                let tagged = self.tag_of(command.address);
                if tagged == Some(command.gufi) || facts.tag.target_same {
                    return Err(TAG_CARRIES_SAME);
                }
                if tagged.is_some() || facts.tag.target_other {
                    return Err(TAG_CARRIES_OTHER);
                }
                if self.tags.len() >= MAX_TAGS {
                    return Err(TAG_TABLE_FULL);
                }
            }
            _ => {
                if self.tag_points.len() >= MAX_TAG_POINTS {
                    return Err(TAG_POINTS_FULL);
                }
                if self.tags.len() >= MAX_TAGS {
                    return Err(TAG_TABLE_FULL);
                }
            }
        }
        Ok(())
    }

    fn decide_coast(&self, gufi: u128, facts: &Facts) -> Result<(), &'static str> {
        let flight = facts.flight.ok_or(COAST_NO_FLIGHT)?;
        if !matches!(
            flight.plan_state,
            oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
        ) {
            return Err(COAST_PLAN_STATE);
        }
        if facts.live {
            return Err(COAST_IN_SURVEILLANCE);
        }
        if self.coasts.iter().any(|c| c.gufi == gufi) {
            return Err(COAST_ALREADY);
        }
        if self.coasts.len() >= MAX_COASTS {
            return Err(COAST_FULL);
        }
        facts.route_problem.map_or(Ok(()), Err)
    }

    fn decide_release(&self, command: &TrackCommand, facts: &Facts) -> Result<(), &'static str> {
        let state = facts.flight.map_or(oa_flight::ST_NONE, |f| f.plan_state);
        let existing = self.release_of(command.gufi);
        let held = existing.filter(|r| r.state != ReleaseState::Withdrawn);
        match command.op {
            TrackOp::Withdraw => return held.map(|_| ()).ok_or(NOT_RELEASED),
            TrackOp::Void { .. } => {
                return match held {
                    Some(r) if r.state == ReleaseState::Released => Ok(()),
                    _ => Err(NOT_RELEASED),
                };
            }
            _ => {}
        }
        if !matches!(state, oa_flight::ST_PROPOSED | oa_flight::ST_ACTIVE) {
            return Err(NOT_WAITING);
        }
        match (command.op, held) {
            (TrackOp::Release, Some(r))
                if r.state == ReleaseState::Released
                    && r.release_at_ns == 0
                    && r.void_at_ns == 0 =>
            {
                return Err(ALREADY_RELEASED)
            }
            (TrackOp::Hold { .. }, Some(r)) if r.state == ReleaseState::HoldForRelease => {
                return Err(ALREADY_HELD)
            }
            _ => {}
        }
        if existing.is_none() && self.releases.len() >= MAX_RELEASES {
            return Err(RELEASES_FULL);
        }
        Ok(())
    }

    fn decide_area(&self, id: &[u8; 8], on: bool) -> Result<(), &'static str> {
        if self.areas.is_empty() {
            return Err(NO_AREA_FILE);
        }
        let area = self
            .areas
            .iter()
            .find(|a| a.id == *id)
            .ok_or(NO_SUCH_AREA)?;
        if area.on == on {
            return Err(AREA_ALREADY);
        }
        if !on && self.areas.iter().filter(|a| a.on).count() == 1 {
            return Err(LAST_AREA);
        }
        Ok(())
    }

    /// Takes the entry into the table, after its record is on the chain. `decide` has passed.
    pub fn apply(&mut self, command: &TrackCommand, facts: &Facts) -> Result<(), &'static str> {
        let address = command.address;
        let plan = facts.flight.map_or((0, 0), |f| (f.address, f.code));
        match command.op {
            TrackOp::Start => self.set_mark(address, 0, DROPPED | SUSPENDED | FREED, 0, (0, 0)),
            TrackOp::StartAt { lat_e7, lon_e7 } => {
                if self.points.capacity() == 0 {
                    self.points.reserve_exact(MAX_START_POINTS);
                }
                self.points.push(StartPoint {
                    lat_e7,
                    lon_e7,
                    until_ns: command.time_ns.saturating_add(START_POINT_LIFE_NS),
                });
            }
            TrackOp::Tag { key, .. } => {
                // A tag is the controller's association: it lifts a drop and a free of the target.
                self.set_mark(key, 0, DROPPED | FREED, 0, (0, 0));
                self.put_tag(key, command.gufi);
            }
            TrackOp::TagAt { lat_e7, lon_e7, .. } => {
                if self.tag_points.capacity() == 0 {
                    self.tag_points.reserve_exact(MAX_TAG_POINTS);
                }
                self.tag_points.push(TagPoint {
                    gufi: command.gufi,
                    lat_e7,
                    lon_e7,
                    until_ns: command.time_ns.saturating_add(START_POINT_LIFE_NS),
                });
            }
            TrackOp::Drop => {
                self.remove_tag(address);
                self.set_mark(address, DROPPED, 0, command.gufi, plan);
            }
            TrackOp::Suspend => self.set_mark(address, SUSPENDED, 0, command.gufi, plan),
            TrackOp::Free => {
                self.remove_tag(address);
                self.set_mark(address, FREED, 0, command.gufi, plan);
            }
            TrackOp::Coast {
                callsign,
                lat_e7,
                lon_e7,
                age_s,
                speed_kt,
            } => {
                if self.coasts.capacity() == 0 {
                    self.coasts.reserve_exact(MAX_COASTS);
                }
                self.coasts.push(CoastTrack {
                    gufi: command.gufi,
                    address: plan.0,
                    callsign,
                    lat_e7,
                    lon_e7,
                    report_ns: command
                        .time_ns
                        .saturating_sub(i64::from(age_s).saturating_mul(1_000_000_000)),
                    speed_kt,
                    unit: u8::try_from(command.principal).unwrap_or(0),
                });
            }
            TrackOp::Release
            | TrackOp::Withdraw
            | TrackOp::Hold { .. }
            | TrackOp::ReleaseTime { .. }
            | TrackOp::Void { .. } => self.apply_release(command),
            TrackOp::Area { id, on } => {
                let area = self
                    .areas
                    .iter_mut()
                    .find(|a| a.id == id)
                    .ok_or(NO_SUCH_AREA)?;
                area.on = on;
            }
        }
        Ok(())
    }

    fn apply_release(&mut self, command: &TrackCommand) {
        let minute = |m: u32| i64::from(m).saturating_mul(60_000_000_000);
        let held = self.release_of(command.gufi);
        let base = Release {
            gufi: command.gufi,
            address: command.address,
            unit: u8::try_from(command.principal).unwrap_or(0),
            time_ns: command.time_ns,
            state: ReleaseState::Released,
            delay_min: 0,
            release_at_ns: 0,
            void_at_ns: 0,
        };
        let row = match command.op {
            TrackOp::Withdraw => Release {
                state: ReleaseState::Withdrawn,
                ..base
            },
            TrackOp::Hold { delay_min } => Release {
                state: ReleaseState::HoldForRelease,
                delay_min,
                ..base
            },
            TrackOp::ReleaseTime { minutes } => Release {
                release_at_ns: command.time_ns.saturating_add(minute(minutes)),
                ..base
            },
            TrackOp::Void { minutes } => Release {
                void_at_ns: command.time_ns.saturating_add(minute(minutes)),
                ..held.map_or(base, |r| Release {
                    time_ns: command.time_ns,
                    unit: base.unit,
                    ..r
                })
            },
            _ => base,
        };
        match self.releases.iter_mut().find(|r| r.gufi == command.gufi) {
            Some(slot) => *slot = row,
            None => {
                if self.releases.capacity() == 0 {
                    self.releases.reserve_exact(MAX_RELEASES);
                }
                self.releases.push(row);
            }
        }
    }
}

/// Whether a report is within the start radius of a point, by the flat-earth distance (the radius
/// is two nautical miles, far inside the error of the flat plane).
fn within(lat_a: i32, lon_a: i32, lat_b: i32, lon_b: i32) -> bool {
    const M_PER_E7: f64 = 0.011_131_949_079_327_36;
    let dlat = f64::from(lat_b) - f64::from(lat_a);
    let mid = (f64::from(lat_a) + f64::from(lat_b)) / 2.0 / 1.0e7;
    let dlon = (f64::from(lon_b) - f64::from(lon_a)) * oa_math::cos(mid.to_radians());
    let metres = (dlat * dlat + dlon * dlon).sqrt() * M_PER_E7;
    metres <= START_POINT_RADIUS_M
}

// ---- the coast route ----

/// A point on the local plane about a coast report: metres east and north.
type Metres = (f64, f64);

/// The position of a coast track at `now_ns`, along `route` (latitude and longitude of its points,
/// in order): the point of the route nearest the report is the start, and the track goes on from
/// it for the distance the speed gives over the time since the report. `None` when the route has
/// fewer than two points or the report is further than [`COAST_MAX_OFF_ROUTE_M`] from it.
pub fn propagate(route: &[(i32, i32)], coast: &CoastTrack, now_ns: i64) -> Option<CoastPoint> {
    const M_PER_E7: f64 = 0.011_131_949_079_327_36;
    if route.len() < 2 {
        return None;
    }
    // A local flat plane about the report: metres east and north.
    let cos = oa_math::cos((f64::from(coast.lat_e7) / 1.0e7).to_radians());
    let local = |(lat, lon): (i32, i32)| {
        (
            f64::from(lon.saturating_sub(coast.lon_e7)) * M_PER_E7 * cos,
            f64::from(lat.saturating_sub(coast.lat_e7)) * M_PER_E7,
        )
    };
    let mut best: Option<(f64, usize, f64)> = None;
    for (i, pair) in route.windows(2).enumerate() {
        let [from, to] = pair else { continue };
        let (a, b) = (local(*from), local(*to));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((0.0 - a.0) * dx + (0.0 - a.1) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (px, py) = (a.0 + t * dx, a.1 + t * dy);
        let d = (px * px + py * py).sqrt();
        if best.is_none_or(|(bd, ..)| d < bd) {
            best = Some((d, i, t));
        }
    }
    let (d, mut leg, t) = best?;
    if d > COAST_MAX_OFF_ROUTE_M {
        return None;
    }
    let elapsed_s = (now_ns.saturating_sub(coast.report_ns)).max(0) as f64 / 1.0e9;
    let mut remaining = elapsed_s * f64::from(coast.speed_kt) * 0.514_444;
    let seg = |leg: usize| -> Option<(Metres, Metres, f64)> {
        let a = local(*route.get(leg)?);
        let b = local(*route.get(leg + 1)?);
        let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        Some((a, b, len))
    };
    let (a0, b0, l0) = seg(leg)?;
    let mut pos_a = (a0.0 + t * (b0.0 - a0.0), a0.1 + t * (b0.1 - a0.1));
    let mut at_end = false;
    let mut leg_len = l0 * (1.0 - t);
    let mut target = b0;
    loop {
        if remaining <= leg_len {
            let f = if leg_len > 0.0 {
                remaining / leg_len
            } else {
                0.0
            };
            pos_a = (
                pos_a.0 + f * (target.0 - pos_a.0),
                pos_a.1 + f * (target.1 - pos_a.1),
            );
            break;
        }
        remaining -= leg_len;
        pos_a = target;
        leg += 1;
        match seg(leg) {
            Some((_, b, len)) => {
                target = b;
                leg_len = len;
            }
            None => {
                at_end = true;
                break;
            }
        }
    }
    let lat = f64::from(coast.lat_e7) + pos_a.1 / M_PER_E7;
    let lon = f64::from(coast.lon_e7) + pos_a.0 / (M_PER_E7 * cos);
    Some(CoastPoint {
        callsign: coast.callsign,
        lat_e7: lat.round() as i32,
        lon_e7: lon.round() as i32,
        age_s: (elapsed_s.max(0.0)) as u32,
        speed_kt: coast.speed_kt,
        at_route_end: at_end,
    })
}

// ---- the record ----

fn audit_event(
    command: &TrackCommand,
    time_ns: u64,
    role: oa_audit_core::Role,
    outcome: Result<(), &str>,
) -> Result<Event, String> {
    let word = command.op.word();
    let mut details = String::from("TRK-V1\n");
    let _ = write!(
        details,
        "unit\t{}\nop\t{word}\naddress\t{:06X}\nflight\t{:032x}\n",
        command.principal, command.address, command.gufi
    );
    match outcome {
        Ok(()) => details.push_str("result\taccepted\n"),
        Err(reason) => {
            let _ = write!(
                details,
                "result\trefused\nrefusal\t{}\n",
                clean(reason, 160)
            );
        }
    }
    let target_text = format!(
        "TRACK unit={} {word} {:06X}",
        command.principal, command.address
    );
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("track audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("track audit details: {error:?}"))?;
    let event = Event {
        principal: command.principal,
        role,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("track audit event: {error:?}"))?;
    Ok(event)
}

/// Takes one entry on the entry chain. `outcome` is [`TrackControl::decide`]'s answer, worked out
/// by the caller; `clock_ns` is the session clock. Refusals in order: the principal or time not
/// positive, not a local unit, not allowed, or in a sealed window (none audited: there is no role
/// to record); then, each audited as refused, a time before the session clock and `outcome`'s own.
/// The record is appended first; only when it is on the chain is the receipt returned, for the
/// caller to apply.
pub(crate) fn run(
    outcome: Result<(), &'static str>,
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    command: &TrackCommand,
    lost: &mut u64,
) -> Result<TrackReceipt, TrackRefusal> {
    let mut sink = crate::entry_held::Sink::direct();
    let ran = run_with(outcome, clock_ns, audit, command, &mut sink);
    *lost = lost.saturating_add(sink.lost());
    match ran {
        Ok(Pass::Done(receipt)) => Ok(receipt),
        Ok(Pass::Queued) => Err(refuse(crate::entry_held::DIRECT_QUEUED)),
        Err(refusal) => Err(refusal),
    }
}

/// [`run`] with the command's records going where `sink` says: on the chain now, queued with the
/// command waiting (pass 1), compared with the record admitted (pass 2), or queued with the command
/// taking effect at once (see [`takes_effect_at_once`]).
pub(crate) fn run_with(
    outcome: Result<(), &'static str>,
    clock_ns: Option<i64>,
    audit: &mut AlertControlAudit,
    command: &TrackCommand,
    sink: &mut Sink<'_>,
) -> Result<Pass<TrackReceipt>, TrackRefusal> {
    if command.principal == 0 || command.time_ns <= 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    if !(1..=2).contains(&command.principal) {
        return Err(refuse(NO_ACTOR));
    }
    let role = oa_audit_core::authorize_principal(
        &audit.registry,
        command.principal,
        Action::ControllerEntry,
    )
    .map_err(|error| {
        refuse(format!(
            "track principal refused: {error:?}; REPORT TO TECHNICIAN"
        ))
    })?;
    let time_ns = u64::try_from(command.time_ns)
        .map_err(|_| refuse("command time overflows; REPORT TO TECHNICIAN"))?;
    if oa_sealed::in_sealed_window(command.time_ns) {
        return Err(refuse(
            "command time is in a sealed window; REPORT TO TECHNICIAN",
        ));
    }
    let outcome = match outcome {
        Ok(()) if !sink.skips_clock() && clock_ns.is_some_and(|clock| command.time_ns < clock) => {
            Err("the command is dated before the session clock; REPORT TO TECHNICIAN")
        }
        other => other,
    };
    let event = audit_event(command, time_ns, role, outcome).map_err(refuse)?;
    let landing = match outcome {
        Ok(()) => sink.land(audit, event, |reason| {
            audit_event(command, time_ns, role, Err(reason)).ok()
        }),
        Err(_) => match sink.append(audit, event, Record::Refusal) {
            Append::Recorded { .. } | Append::Queued => Landing::Queued,
            Append::Failed(error) => Landing::Failed(error),
        },
    };
    let audit_sequence = match landing {
        Landing::Recorded(sequence) => sequence,
        Landing::Waiting => return Ok(Pass::Queued),
        Landing::Queued => AUDIT_QUEUED,
        Landing::Lost => AUDIT_NOT_RECORDED,
        Landing::Refused { reason, audited } => return Err(TrackRefusal { reason, audited }),
        Landing::Failed(error) => {
            return Err(match outcome {
                // The record is not on the chain, so the command does not take effect.
                Ok(()) => refuse(format!(
                    "track audit append: {error:?}; REPORT TO TECHNICIAN"
                )),
                Err(reason) => refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                )),
            });
        }
    };
    match outcome {
        Ok(()) => Ok(Pass::Done(TrackReceipt {
            audit_sequence,
            op: command.op,
            address: command.address,
        })),
        Err(reason) => Err(TrackRefusal {
            reason: reason.to_owned(),
            audited: true,
        }),
    }
}

/// Whether a track entry takes effect at once, whatever the disk does, and its record is queued
/// behind it. The rule: what restores a display or a restriction, or takes authority away, never
/// waits for a disk; what hides, or gives authority, waits for its record.
///
/// * At once: a start (it lifts the hold that kept the data block off the scope), a start at a
///   point, a withdrawn release, a hold for release and a clearance void time (each takes a
///   departure's authority away, and no other position gains or loses anything by its being
///   early), and an auto-acquisition area turned on (it restores the tagging the area stands for).
/// * Waits: a drop (it ends the flight's association and takes its data off the target, so it
///   hides), a suspend or free (hide the data block), a coast, a tag, a release and a release time
///   (give authority), and an area turned off.
///
/// A start that takes effect refuses a held drop, suspend or free alike, and one that is refused
/// cancels those the same position holds.
pub fn takes_effect_at_once(op: &TrackOp) -> bool {
    matches!(
        op,
        TrackOp::Start
            | TrackOp::StartAt { .. }
            | TrackOp::Withdraw
            | TrackOp::Hold { .. }
            | TrackOp::Void { .. }
            | TrackOp::Area { on: true, .. }
    )
}

/// The refusal record of a held command that is refused before or after it took effect, from the
/// command alone.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    command: &TrackCommand,
    reason: &str,
) -> Option<Event> {
    let role = oa_audit_core::authorize_principal(
        &audit.registry,
        command.principal,
        Action::ControllerEntry,
    )
    .ok()?;
    let time_ns = u64::try_from(command.time_ns).ok()?;
    audit_event(command, time_ns, role, Err(reason)).ok()
}

/// The words a track row begins with, before what the command came to.
pub fn row_label(unit: u32, command: &TrackCommand) -> String {
    match command.op {
        TrackOp::Drop => format!("TRACK DROPPED BY POSITION {unit}"),
        op => format!("TRACK UNIT {unit} {}", op.word()),
    }
}

/// What a command that waited for its record says when it took effect: the words after its label,
/// as the row of the same command taken at its step reads.
pub fn done_text(unit: u32, command: &TrackCommand, receipt: &TrackReceipt) -> String {
    let line = receipt_line(unit, receipt);
    let label = row_label(unit, command);
    line.strip_prefix(&label)
        .unwrap_or(&line)
        .trim_start()
        .to_owned()
}

#[cfg(test)]
#[path = "track_control_tests.rs"]
mod tests;
