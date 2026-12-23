//! Console grammar for the conflict-alert controls beyond one pair (shell): a group suppression,
//! a conflict-alert area inhibit, the terrain-warning inhibits (an adapted volume, one aircraft,
//! the whole function), and the removal of any control.
//! Each command names its principal, the role that principal claims and a reason; the session
//! checks the claim against its registry and audits the command before it takes effect
//! (`crate::alert_control`). This module only reads the text into plain data.
//!
//! ```text
//! CA_GROUP        <principal> <role> <seconds> <addr>,<addr>,... <reason>
//! CA_INHIBIT      <principal> <role> <seconds> <low ft> <high ft> <lat,lon>/<lat,lon>/... <reason>
//! TERRAIN_INHIBIT          <principal> <role> <volume id> <reason>
//! TERRAIN_INHIBIT_AIRCRAFT <principal> <role> <addr> <VFR|IFR_CANCELLED|BELOW_MIN_KNOWN> <reason>
//! TERRAIN_INHIBIT_ALL      <principal> <role> <reason>
//! CA_REMOVE       <principal> <role> <pair|group|area|terrain|terrain-aircraft|terrain-all> <id> <reason>
//! ```
//!
//! The reason is the rest of the line, one to 32 characters. A terrain inhibit has no duration and
//! no area of its own: a volume is named by the id the facility adapted it under, an aircraft
//! inhibit is for one of three cases and ends with the track or the flight's active status, and
//! the whole function is for the facility manager (the registry's configure role) alone.

use crate::alert_control::{AlertControlKind, AlertControlRequest};
use crate::operator::{parse_address, parse_degrees_e7};
use crate::surveillance::SECOND_NS;
use oa_audit_core::Role;
use oa_safety::geom::{Vertex, MAX_VERTICES};
use oa_safety::inhibit::{GroupSuppressPurpose, TrackCase, GROUP_TRACK_CAP, REASON_BYTES};

/// What a control command asks for. Fixed arrays keep the action plain `Copy` data.
// A7.2: cold enum, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlWhat {
    /// Suppress alerts among `count` tracks of `members` for `seconds`.
    Group {
        members: [u32; GROUP_TRACK_CAP],
        count: u8,
        seconds: u32,
    },
    /// Inhibit conflict alert in the polygon of `count` vertices and the altitude band for
    /// `seconds`.
    Area {
        alt_low_ft: i32,
        alt_high_ft: i32,
        vertices: [Vertex; MAX_VERTICES],
        count: u8,
        seconds: u32,
    },
    /// Inhibit terrain warning in the adapted volume `volume`.
    TerrainVolume { volume: u32 },
    /// Inhibit the terrain warning of the aircraft `addr` for `case`.
    TerrainAircraft { addr: u32, case: TrackCase },
    /// Inhibit the whole terrain warning function.
    TerrainAll,
    /// End the control `id` of `kind` now.
    Remove { kind: AlertControlKind, id: u32 },
    /// Acknowledge the emergency alert of the aircraft `addr` for the code `code` (the sound
    /// only: the alert stays while the code does).
    Emergency { addr: u32, code: u16 },
}

/// One control command: who, in which role, why, what.
// A7.2: cold struct, size guard waived; one per console command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlEntry {
    pub principal: u64,
    pub role: Role,
    pub reason: [u8; REASON_BYTES],
    pub reason_len: u8,
    pub what: ControlWhat,
}

impl ControlEntry {
    /// The reason as text.
    pub fn reason_text(&self) -> String {
        let used = self
            .reason
            .get(..usize::from(self.reason_len))
            .unwrap_or(&[]);
        String::from_utf8_lossy(used).into_owned()
    }

    /// The command word and what it names, for the console row.
    pub fn label(&self) -> String {
        let verb = match self.what {
            ControlWhat::Group { .. } => "CA_GROUP".to_owned(),
            ControlWhat::Area { .. } => "CA_INHIBIT".to_owned(),
            ControlWhat::TerrainVolume { .. } => "TERRAIN_INHIBIT".to_owned(),
            ControlWhat::TerrainAircraft { .. } => "TERRAIN_INHIBIT_AIRCRAFT".to_owned(),
            ControlWhat::TerrainAll => "TERRAIN_INHIBIT_ALL".to_owned(),
            ControlWhat::Remove { kind, id } => {
                format!("CA_REMOVE {} {id}", kind_word(kind))
            }
            ControlWhat::Emergency { .. } => "EMERGENCY_ACK".to_owned(),
        };
        format!("{verb} P{}", self.principal)
    }

    /// The library request this command makes.
    pub fn request(&self) -> AlertControlRequest {
        match self.what {
            ControlWhat::Group {
                members,
                count,
                seconds,
            } => AlertControlRequest::GroupSuppress {
                members: members.get(..usize::from(count)).unwrap_or(&[]).to_vec(),
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: seconds_ns(seconds),
            },
            ControlWhat::Area {
                alt_low_ft,
                alt_high_ft,
                vertices,
                count,
                seconds,
            } => AlertControlRequest::AreaInhibit {
                vertices: vertices.get(..usize::from(count)).unwrap_or(&[]).to_vec(),
                alt_low_ft,
                alt_high_ft,
                duration_ns: seconds_ns(seconds),
            },
            ControlWhat::TerrainVolume { volume } => AlertControlRequest::TerrainVolume { volume },
            ControlWhat::TerrainAircraft { addr, case } => {
                AlertControlRequest::TerrainAircraft { addr, case }
            }
            ControlWhat::TerrainAll => AlertControlRequest::TerrainAll,
            ControlWhat::Remove { kind, id } => AlertControlRequest::Remove { kind, id },
            ControlWhat::Emergency { addr, code } => {
                AlertControlRequest::EmergencyAcknowledge { addr, code }
            }
        }
    }
}

fn kind_word(kind: AlertControlKind) -> &'static str {
    match kind {
        AlertControlKind::Pair => "pair",
        AlertControlKind::Group => "group",
        AlertControlKind::Area => "area",
        AlertControlKind::Terrain => "terrain",
        AlertControlKind::TerrainAircraft => "terrain-aircraft",
        AlertControlKind::TerrainAll => "terrain-all",
        AlertControlKind::Emergency => "emergency",
        AlertControlKind::EmergencyMark => "emergency-mark",
    }
}

/// Whole seconds as nanoseconds; a `u32` of seconds always fits.
fn seconds_ns(seconds: u32) -> i64 {
    i64::from(seconds).saturating_mul(SECOND_NS)
}

fn parse_role(text: &str) -> Result<Role, String> {
    role_from_code(match text {
        "monitor" => 1,
        "operate" => 2,
        "configure" => 3,
        _ => 0,
    })
}

/// The role a code names (1 monitor, 2 operate, 3 configure), whether the code is read from typed
/// words or carried in a request.
pub(crate) fn role_from_code(code: u8) -> Result<Role, String> {
    match code {
        1 => Ok(Role::Monitor),
        2 => Ok(Role::Operate),
        3 => Ok(Role::Configure),
        _ => Err("role must be monitor, operate or configure".into()),
    }
}

fn parse_seconds(text: &str, verb: &str) -> Result<u32, String> {
    check_seconds(text.parse::<u32>().unwrap_or(0), verb)
}

/// The rule for a duration in whole seconds: positive.
pub(crate) fn check_seconds(seconds: u32, verb: &str) -> Result<u32, String> {
    if seconds > 0 {
        Ok(seconds)
    } else {
        Err(format!(
            "{verb} requires a positive whole number of seconds"
        ))
    }
}

fn parse_reason(words: &[&str], verb: &str) -> Result<([u8; REASON_BYTES], u8), String> {
    check_reason(words.join(" ").as_bytes(), verb)
}

/// The rule for the reason of a control entry, whether typed or carried in a request: 1 to
/// `REASON_BYTES` bytes, returned zero filled with its length.
pub(crate) fn check_reason(bytes: &[u8], verb: &str) -> Result<([u8; REASON_BYTES], u8), String> {
    let bad = || format!("{verb} requires a reason of 1 to {REASON_BYTES} characters");
    if bytes.is_empty() || bytes.len() > REASON_BYTES {
        return Err(bad());
    }
    let mut reason = [0u8; REASON_BYTES];
    for (slot, byte) in reason.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    let len = u8::try_from(bytes.len()).map_err(|_| bad())?;
    Ok((reason, len))
}

/// Puts `address` (already read by the address rule) as the next member of a group, or refuses
/// when the group is full.
pub(crate) fn push_member(
    members: &mut [u32; GROUP_TRACK_CAP],
    count: &mut usize,
    address: u32,
) -> Result<(), String> {
    let Some(slot) = members.get_mut(*count) else {
        return Err(format!("CA_GROUP takes at most {GROUP_TRACK_CAP} tracks"));
    };
    *slot = address;
    *count += 1;
    Ok(())
}

fn parse_members(text: &str) -> Result<([u32; GROUP_TRACK_CAP], u8), String> {
    let mut members = [0u32; GROUP_TRACK_CAP];
    let mut count = 0usize;
    for part in text.split(',') {
        push_member(&mut members, &mut count, parse_address(part, "CA_GROUP")?)?;
    }
    let count = u8::try_from(count).map_err(|_| "CA_GROUP track count".to_owned())?;
    Ok((members, count))
}

/// Puts the point as the next vertex of an area, or refuses when it is out of range or the area
/// is full; the count is the vertices given so far.
pub(crate) fn push_vertex(
    vertices: &mut [Vertex; MAX_VERTICES],
    count: &mut usize,
    (lat, lon): Vertex,
    verb: &str,
) -> Result<(), String> {
    let bad = || format!("{verb} area must be lat,lon points joined by /, at most {MAX_VERTICES}");
    if !oa_display::console::point_in_range(lat, lon) {
        return Err(bad());
    }
    *vertices.get_mut(*count).ok_or_else(bad)? = (lat, lon);
    *count += 1;
    Ok(())
}

/// The rule for the number of an adapted terrain volume: positive.
pub(crate) fn check_volume(volume: u32) -> Result<u32, String> {
    if volume > 0 {
        Ok(volume)
    } else {
        Err("TERRAIN_INHIBIT requires an adapted volume number".to_owned())
    }
}

/// The refusal for a track case that is none of the three.
pub(crate) const CASE_TEXT: &str =
    "TERRAIN_INHIBIT_AIRCRAFT takes VFR, IFR_CANCELLED or BELOW_MIN_KNOWN";

/// The refusal for a kind of control that is none of the seven.
pub(crate) const REMOVE_KIND_TEXT: &str =
    "CA_REMOVE takes pair, group, area, terrain, terrain-aircraft, terrain-all or emergency";

/// The refusal for an emergency code that is not four octal digits.
pub(crate) const EMERGENCY_CODE_TEXT: &str =
    "EMERGENCY_ACK takes the four octal digits of the code, 7700, 7600, 7500 or 7400";

/// An emergency code as typed: four octal digits. Whether it is an emergency code is the table's
/// check, which the audit records as a refusal.
fn parse_emergency_code(text: &str) -> Result<u16, String> {
    if text.len() != 4 {
        return Err(EMERGENCY_CODE_TEXT.to_owned());
    }
    u16::from_str_radix(text, 8).map_err(|_| EMERGENCY_CODE_TEXT.to_owned())
}

/// The refusal for a code argument over four octal digits, in a request from a display.
pub(crate) fn check_emergency_code(code: u32) -> Result<u16, String> {
    u16::try_from(code)
        .ok()
        .filter(|c| *c <= 0o7777)
        .ok_or_else(|| EMERGENCY_CODE_TEXT.to_owned())
}

fn parse_polygon(text: &str, verb: &str) -> Result<([Vertex; MAX_VERTICES], u8), String> {
    let bad = || format!("{verb} area must be lat,lon points joined by /, at most {MAX_VERTICES}");
    let mut vertices = [(0i32, 0i32); MAX_VERTICES];
    let mut count = 0usize;
    for point in text.split('/') {
        let (lat, lon) = point.split_once(',').ok_or_else(bad)?;
        // Read to the widest an i32 of 1e-7 degrees holds; the range is `point_in_range`.
        let lat = parse_degrees_e7(lat, 214).ok_or_else(bad)?;
        let lon = parse_degrees_e7(lon, 214).ok_or_else(bad)?;
        push_vertex(&mut vertices, &mut count, (lat, lon), verb)?;
    }
    let count = u8::try_from(count).map_err(|_| bad())?;
    Ok((vertices, count))
}

fn parse_feet(text: &str, verb: &str) -> Result<i32, String> {
    text.parse::<i32>()
        .map_err(|_| format!("{verb} altitudes must be whole feet"))
}

/// The control command in `fields` (the line split on white space), or `None` when the first
/// field is not one of the control verbs.
pub fn parse_control(fields: &[&str]) -> Option<Result<ControlEntry, String>> {
    let (verb, rest) = fields.split_first()?;
    let verb: &'static str = match *verb {
        "CA_GROUP" => "CA_GROUP",
        "CA_INHIBIT" => "CA_INHIBIT",
        "TERRAIN_INHIBIT" => "TERRAIN_INHIBIT",
        "TERRAIN_INHIBIT_AIRCRAFT" => "TERRAIN_INHIBIT_AIRCRAFT",
        "TERRAIN_INHIBIT_ALL" => "TERRAIN_INHIBIT_ALL",
        "CA_REMOVE" => "CA_REMOVE",
        "EMERGENCY_ACK" => "EMERGENCY_ACK",
        _ => return None,
    };
    Some(parse_control_fields(verb, rest))
}

fn parse_control_fields(verb: &'static str, rest: &[&str]) -> Result<ControlEntry, String> {
    let usage = || format!("{verb} is malformed; see the control grammar");
    let [principal, role, tail @ ..] = rest else {
        return Err(usage());
    };
    let principal = principal
        .parse::<u64>()
        .map_err(|_| format!("{verb} requires a principal number"))?;
    let role = parse_role(role)?;
    let (what, words) = match (verb, tail) {
        ("CA_GROUP", [seconds, members, words @ ..]) => {
            let seconds = parse_seconds(seconds, verb)?;
            let (members, count) = parse_members(members)?;
            (
                ControlWhat::Group {
                    members,
                    count,
                    seconds,
                },
                words,
            )
        }
        ("CA_INHIBIT", [seconds, low, high, area, words @ ..]) => {
            let seconds = parse_seconds(seconds, verb)?;
            let (vertices, count) = parse_polygon(area, verb)?;
            (
                ControlWhat::Area {
                    alt_low_ft: parse_feet(low, verb)?,
                    alt_high_ft: parse_feet(high, verb)?,
                    vertices,
                    count,
                    seconds,
                },
                words,
            )
        }
        ("TERRAIN_INHIBIT", [volume, words @ ..]) => {
            let volume = check_volume(volume.parse::<u32>().unwrap_or(0))?;
            (ControlWhat::TerrainVolume { volume }, words)
        }
        ("TERRAIN_INHIBIT_AIRCRAFT", [addr, case, words @ ..]) => {
            let addr = parse_address(addr, verb)?;
            let case = TrackCase::parse(case).ok_or_else(|| CASE_TEXT.to_owned())?;
            (ControlWhat::TerrainAircraft { addr, case }, words)
        }
        ("TERRAIN_INHIBIT_ALL", words) => (ControlWhat::TerrainAll, words),
        ("CA_REMOVE", [kind, id, words @ ..]) => {
            let kind = match *kind {
                "pair" => AlertControlKind::Pair,
                "group" => AlertControlKind::Group,
                "area" => AlertControlKind::Area,
                "terrain" => AlertControlKind::Terrain,
                "terrain-aircraft" => AlertControlKind::TerrainAircraft,
                "terrain-all" => AlertControlKind::TerrainAll,
                "emergency" => AlertControlKind::Emergency,
                _ => return Err(REMOVE_KIND_TEXT.into()),
            };
            let id = id
                .parse::<u32>()
                .map_err(|_| "CA_REMOVE requires a control number".to_owned())?;
            (ControlWhat::Remove { kind, id }, words)
        }
        ("EMERGENCY_ACK", [addr, code, words @ ..]) => {
            let addr = parse_address(addr, verb)?;
            let code = parse_emergency_code(code)?;
            (ControlWhat::Emergency { addr, code }, words)
        }
        _ => return Err(usage()),
    };
    let (reason, reason_len) = parse_reason(words, verb)?;
    Ok(ControlEntry {
        principal,
        role,
        reason,
        reason_len,
        what,
    })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )]

    use super::*;

    fn parse(line: &str) -> Result<ControlEntry, String> {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        parse_control(&fields).expect("a control verb")
    }

    fn err(line: &str) -> String {
        parse(line).expect_err(line)
    }

    // REQ: OA-CA-062
    #[test]
    fn a_line_that_is_not_a_control_verb_is_left_to_the_other_grammar() {
        assert!(parse_control(&[]).is_none());
        assert!(parse_control(&["CA_SUPPRESS", "ABC101"]).is_none());
        assert!(parse_control(&["CA_RESTORE", "1"]).is_none());
        assert!(parse_control(&["ca_group", "1"]).is_none());
        assert!(parse_control(&["CA_GROUPS", "1"]).is_none());
    }

    // REQ: OA-CA-062
    #[test]
    fn a_group_command_carries_principal_role_seconds_members_and_reason() {
        let entry = parse("CA_GROUP 51 operate 30 ac0001,0xac0002 SPECIAL  OP").unwrap();
        assert_eq!(entry.principal, 51);
        assert_eq!(entry.role, Role::Operate);
        assert_eq!(entry.reason_text(), "SPECIAL OP");
        assert_eq!(entry.reason_len, 10);
        assert_eq!(entry.label(), "CA_GROUP P51");
        assert_eq!(
            entry.request(),
            AlertControlRequest::GroupSuppress {
                members: vec![0xac0001, 0xac0002],
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: 30 * SECOND_NS,
            }
        );
        assert_eq!(
            parse("CA_GROUP 1 configure 1 1 R").unwrap().role,
            Role::Configure
        );
        assert_eq!(
            parse("CA_GROUP 1 monitor 1 1 R").unwrap().role,
            Role::Monitor
        );
    }

    // REQ: OA-CA-062
    #[test]
    fn every_field_of_a_group_command_is_checked_at_its_boundary() {
        // principal and role
        assert_eq!(parse("CA_GROUP 0 operate 1 1 R").unwrap().principal, 0);
        assert_eq!(
            parse("CA_GROUP 18446744073709551615 operate 1 1 R")
                .unwrap()
                .principal,
            u64::MAX
        );
        assert_eq!(
            err("CA_GROUP 18446744073709551616 operate 1 1 R"),
            "CA_GROUP requires a principal number"
        );
        assert_eq!(
            err("CA_GROUP -1 operate 1 1 R"),
            "CA_GROUP requires a principal number"
        );
        assert_eq!(
            err("CA_GROUP x operate 1 1 R"),
            "CA_GROUP requires a principal number"
        );
        assert_eq!(
            err("CA_GROUP 1 Operate 1 1 R"),
            "role must be monitor, operate or configure"
        );
        assert_eq!(
            err("CA_GROUP 1 admin 1 1 R"),
            "role must be monitor, operate or configure"
        );
        // seconds
        let seconds = "CA_GROUP requires a positive whole number of seconds";
        assert_eq!(err("CA_GROUP 1 operate 0 1 R"), seconds);
        assert_eq!(err("CA_GROUP 1 operate -1 1 R"), seconds);
        assert_eq!(err("CA_GROUP 1 operate 4294967296 1 R"), seconds);
        let longest = parse("CA_GROUP 1 operate 4294967295 1 R").unwrap();
        assert_eq!(
            longest.request(),
            AlertControlRequest::GroupSuppress {
                members: vec![1],
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: 4_294_967_295 * SECOND_NS,
            }
        );
        // addresses: 1 to 0x01ffffff, at most 64
        let address = "CA_GROUP requires a positive full hexadecimal address";
        assert_eq!(err("CA_GROUP 1 operate 1 0 R"), address);
        assert_eq!(err("CA_GROUP 1 operate 1 02000000 R"), address);
        assert_eq!(err("CA_GROUP 1 operate 1 1,,2 R"), address);
        assert_eq!(err("CA_GROUP 1 operate 1 1,zz R"), address);
        assert!(parse("CA_GROUP 1 operate 1 1ffffff R").is_ok());
        let list = |n: u32| {
            (1..=n)
                .map(|a| format!("{a:x}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let full = parse(&format!("CA_GROUP 1 operate 1 {} R", list(64))).unwrap();
        let ControlWhat::Group { members, count, .. } = full.what else {
            panic!("a group");
        };
        assert_eq!((count, members[0], members[63]), (64, 1, 64));
        assert_eq!(
            err(&format!("CA_GROUP 1 operate 1 {} R", list(65))),
            "CA_GROUP takes at most 64 tracks"
        );
        // missing fields
        let malformed = "CA_GROUP is malformed; see the control grammar";
        assert_eq!(err("CA_GROUP"), malformed);
        assert_eq!(err("CA_GROUP 1"), malformed);
        assert_eq!(err("CA_GROUP 1 operate 1"), malformed);
        assert_eq!(
            err("CA_GROUP 1 operate 1 1"),
            "CA_GROUP requires a reason of 1 to 32 characters"
        );
    }

    // REQ: OA-CA-062
    #[test]
    fn a_reason_is_one_to_thirty_two_characters() {
        let thirty_two = "ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        assert_eq!(thirty_two.len(), 32);
        let entry = parse(&format!("CA_GROUP 1 operate 1 1 {thirty_two}")).unwrap();
        assert_eq!(
            (entry.reason_len, entry.reason_text()),
            (32, thirty_two.to_owned())
        );
        assert_eq!(
            err(&format!("CA_GROUP 1 operate 1 1 {thirty_two}6")),
            "CA_GROUP requires a reason of 1 to 32 characters"
        );
        // Words are joined by one space, so the joined text is what is measured.
        assert!(parse("CA_GROUP 1 operate 1 1 A B C D E F G H I J K L M N O P").is_ok());
        assert!(parse("CA_GROUP 1 operate 1 1 A B C D E F G H I J K L M N O P Q").is_err());
        assert_eq!(
            parse("CA_GROUP 1 operate 1 1 R").unwrap().reason_text(),
            "R"
        );
    }

    const SQUARE: &str = "41.5,-87.5/41.5,-86.5/40.5,-86.5";

    // REQ: OA-CA-062
    #[test]
    fn an_inhibit_carries_its_area_band_and_net() {
        let ca = parse(&format!(
            "CA_INHIBIT 53 configure 60 10000 30000 {SQUARE} TRAINING"
        ))
        .unwrap();
        let expected = vec![
            (415_000_000, -875_000_000),
            (415_000_000, -865_000_000),
            (405_000_000, -865_000_000),
        ];
        assert_eq!(ca.label(), "CA_INHIBIT P53");
        assert_eq!(ca.reason_text(), "TRAINING");
        assert_eq!(
            ca.request(),
            AlertControlRequest::AreaInhibit {
                vertices: expected.clone(),
                alt_low_ft: 10_000,
                alt_high_ft: 30_000,
                duration_ns: 60 * SECOND_NS,
            }
        );
    }

    // REQ: OA-CA-062
    #[test]
    fn a_terrain_inhibit_names_a_volume_an_aircraft_with_a_case_or_the_whole_function() {
        let volume = parse("TERRAIN_INHIBIT 53 configure 7 RANGE 3").unwrap();
        assert_eq!(volume.label(), "TERRAIN_INHIBIT P53");
        assert_eq!(volume.reason_text(), "RANGE 3");
        assert_eq!(
            volume.request(),
            AlertControlRequest::TerrainVolume { volume: 7 }
        );
        let aircraft = parse("TERRAIN_INHIBIT_AIRCRAFT 51 operate ac0001 VFR NO ALERTS").unwrap();
        assert_eq!(aircraft.label(), "TERRAIN_INHIBIT_AIRCRAFT P51");
        assert_eq!(aircraft.reason_text(), "NO ALERTS");
        assert_eq!(
            aircraft.request(),
            AlertControlRequest::TerrainAircraft {
                addr: 0xac0001,
                case: TrackCase::Vfr
            }
        );
        for (word, case) in [
            ("VFR", TrackCase::Vfr),
            ("IFR_CANCELLED", TrackCase::IfrCancelled),
            ("BELOW_MIN_KNOWN", TrackCase::BelowMinKnown),
        ] {
            let entry = parse(&format!("TERRAIN_INHIBIT_AIRCRAFT 1 operate 1 {word} R")).unwrap();
            assert_eq!(
                entry.request(),
                AlertControlRequest::TerrainAircraft { addr: 1, case }
            );
        }
        let all = parse("TERRAIN_INHIBIT_ALL 53 configure RADAR OUTAGE").unwrap();
        assert_eq!(all.label(), "TERRAIN_INHIBIT_ALL P53");
        assert_eq!(all.request(), AlertControlRequest::TerrainAll);
    }

    // REQ: OA-CA-062
    #[test]
    fn a_terrain_inhibit_takes_no_polygon_and_no_duration_and_only_the_closed_cases() {
        // The free-form shape of the old command is a volume number that is not one.
        assert!(err(&format!(
            "TERRAIN_INHIBIT 1 operate 60 -50 30000 {SQUARE} R"
        ))
        .starts_with("TERRAIN_INHIBIT requires"));
        assert_eq!(
            err(&format!("TERRAIN_INHIBIT 1 operate {SQUARE} R")),
            "TERRAIN_INHIBIT requires an adapted volume number"
        );
        assert_eq!(
            err("TERRAIN_INHIBIT 1 operate 0 R"),
            "TERRAIN_INHIBIT requires an adapted volume number"
        );
        assert_eq!(
            err("TERRAIN_INHIBIT 1 operate 4294967296 R"),
            "TERRAIN_INHIBIT requires an adapted volume number"
        );
        assert!(parse("TERRAIN_INHIBIT 1 operate 4294967295 R").is_ok());
        assert_eq!(
            err("TERRAIN_INHIBIT 1 operate 7"),
            "TERRAIN_INHIBIT requires a reason of 1 to 32 characters"
        );
        assert_eq!(
            err("TERRAIN_INHIBIT 1 operate"),
            "TERRAIN_INHIBIT is malformed; see the control grammar"
        );
        let cases = "TERRAIN_INHIBIT_AIRCRAFT takes VFR, IFR_CANCELLED or BELOW_MIN_KNOWN";
        for case in ["vfr", "NUISANCE", "PILOT_REQUEST", "ALL", "60"] {
            assert_eq!(
                err(&format!("TERRAIN_INHIBIT_AIRCRAFT 1 operate 1 {case} R")),
                cases
            );
        }
        assert_eq!(
            err("TERRAIN_INHIBIT_AIRCRAFT 1 operate zz VFR R"),
            "TERRAIN_INHIBIT_AIRCRAFT requires a positive full hexadecimal address"
        );
        assert_eq!(
            err("TERRAIN_INHIBIT_AIRCRAFT 1 operate 1 VFR"),
            "TERRAIN_INHIBIT_AIRCRAFT requires a reason of 1 to 32 characters"
        );
        assert_eq!(
            err("TERRAIN_INHIBIT_ALL 1 configure"),
            "TERRAIN_INHIBIT_ALL requires a reason of 1 to 32 characters"
        );
    }

    // REQ: OA-CA-062
    #[test]
    fn every_field_of_an_inhibit_is_checked_at_its_boundary() {
        let area = |text: &str| format!("CA_INHIBIT 1 operate 1 0 1 {text} R");
        let bad = "CA_INHIBIT area must be lat,lon points joined by /, at most 32";
        assert_eq!(err(&area("41.5,-87.5/41.5")), bad);
        assert_eq!(err(&area("41.5,-87.5//1,1")), bad);
        assert_eq!(err(&area("41.5,-87.5/a,b/1,1")), bad);
        assert_eq!(err(&area("90.0000001,0/0,0/1,1")), bad);
        assert_eq!(err(&area("0,180.0000001/0,0/1,1")), bad);
        assert!(parse(&area("90,180/-90,-180/0,0")).is_ok());
        let ring = |n: usize| {
            (0..n)
                .map(|i| format!("{}.0,{}.0", i % 80, i % 170))
                .collect::<Vec<_>>()
                .join("/")
        };
        let full = parse(&area(&ring(32))).unwrap();
        let ControlWhat::Area {
            count, vertices, ..
        } = full.what
        else {
            panic!("an area");
        };
        assert_eq!((count, vertices[31]), (32, (310_000_000, 310_000_000)));
        assert_eq!(err(&area(&ring(33))), bad);
        let feet = "CA_INHIBIT altitudes must be whole feet";
        assert_eq!(
            err(&format!("CA_INHIBIT 1 operate 1 1.5 2 {SQUARE} R")),
            feet
        );
        assert_eq!(err(&format!("CA_INHIBIT 1 operate 1 1 x {SQUARE} R")), feet);
        assert_eq!(
            err(&format!("CA_INHIBIT 1 operate 0 1 2 {SQUARE} R")),
            "CA_INHIBIT requires a positive whole number of seconds"
        );
        assert_eq!(
            err(&format!("CA_INHIBIT 1 operate 1 1 2 {SQUARE}")),
            "CA_INHIBIT requires a reason of 1 to 32 characters"
        );
        assert_eq!(
            err("CA_INHIBIT 1 operate 1 1 2"),
            "CA_INHIBIT is malformed; see the control grammar"
        );
    }

    // REQ: OA-CA-062
    #[test]
    fn a_removal_names_the_kind_and_the_number() {
        for (word, kind) in [
            ("pair", AlertControlKind::Pair),
            ("group", AlertControlKind::Group),
            ("area", AlertControlKind::Area),
            ("terrain", AlertControlKind::Terrain),
            ("terrain-aircraft", AlertControlKind::TerrainAircraft),
            ("terrain-all", AlertControlKind::TerrainAll),
        ] {
            let entry = parse(&format!("CA_REMOVE 53 configure {word} 7 END OF EXERCISE")).unwrap();
            assert_eq!(entry.request(), AlertControlRequest::Remove { kind, id: 7 });
            assert_eq!(entry.label(), format!("CA_REMOVE {word} 7 P53"));
            assert_eq!(entry.reason_text(), "END OF EXERCISE");
        }
        assert_eq!(
            parse("CA_REMOVE 1 operate pair 4294967295 R")
                .unwrap()
                .request(),
            AlertControlRequest::Remove {
                kind: AlertControlKind::Pair,
                id: u32::MAX
            }
        );
        assert_eq!(
            err("CA_REMOVE 1 operate pair 4294967296 R"),
            "CA_REMOVE requires a control number"
        );
        assert_eq!(
            err("CA_REMOVE 1 operate pair -1 R"),
            "CA_REMOVE requires a control number"
        );
        assert_eq!(
            err("CA_REMOVE 1 operate Area 1 R"),
            "CA_REMOVE takes pair, group, area, terrain, terrain-aircraft, terrain-all or emergency"
        );
        assert_eq!(
            err("CA_REMOVE 1 operate pair 1"),
            "CA_REMOVE requires a reason of 1 to 32 characters"
        );
        assert_eq!(
            err("CA_REMOVE 1 operate pair"),
            "CA_REMOVE is malformed; see the control grammar"
        );
    }

    // REQ: OA-CA-086
    #[test]
    fn an_emergency_acknowledgment_names_the_aircraft_and_the_four_digit_code() {
        let entry = parse("EMERGENCY_ACK 51 operate AC0001 7700 SEEN").unwrap();
        assert_eq!(
            entry.request(),
            AlertControlRequest::EmergencyAcknowledge {
                addr: 0xac0001,
                code: 0o7700
            }
        );
        assert_eq!(entry.label(), "EMERGENCY_ACK P51");
        assert_eq!(
            parse("CA_REMOVE 1 operate emergency 3 R")
                .unwrap()
                .request(),
            AlertControlRequest::Remove {
                kind: AlertControlKind::Emergency,
                id: 3
            }
        );
        for bad in ["770", "77000", "7800", "77a0", "-700"] {
            assert_eq!(
                err(&format!("EMERGENCY_ACK 1 operate AC0001 {bad} R")),
                EMERGENCY_CODE_TEXT,
                "{bad}"
            );
        }
        assert_eq!(
            err("EMERGENCY_ACK 1 operate AC0001 7700"),
            "EMERGENCY_ACK requires a reason of 1 to 32 characters"
        );
        assert!(err("EMERGENCY_ACK 1 operate AC0001").contains("malformed"));
    }
}
